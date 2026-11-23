//! Physical grouping of already linked fragments within one issue cut.
use super::{Compiled, Product, Source, stream::Stream};
use crate::{Device, Error, Program, Submission, commands::Op};
use std::{borrow::Cow, sync::Arc};

mod report;

const MAX_FRAGMENTS: usize = 32;
pub(super) const MAX_OPS: usize = 128;

pub(super) struct Fragment {
    pub source: Arc<Source>,
    pub bridges: Vec<(usize, Vec<Op>)>,
    pub launches: Vec<Op>,
    pub storage_override: Option<Arc<super::readonly_storage::Replacement>>,
    pub gate: Option<Arc<crate::predicate::Gate>>,
}

impl Fragment {
    pub fn stream(&self) -> Stream<'_> {
        Stream {
            source: &self.source,
            bridges: &self.bridges,
            launches: &self.launches,
            storage_override: self.storage_override.as_deref(),
            gate: self.gate.as_deref(),
        }
    }

    fn op_count(&self) -> usize {
        self.source.ops.len() + self.bridges.iter().map(|(_, ops)| ops.len()).sum::<usize>()
    }

    fn can_group(&self) -> bool {
        self.source.can_group()
    }
}

pub(super) enum Linked {
    Cached(Program),
    New(Fragment, Option<Vec<usize>>),
}

/// Build in logical order, preserving any existing physical encodings.
/// A pending run has no Vulkan allocation yet.
pub struct OrderedBatch<'a> {
    original: &'a [Program],
    selected: Vec<Program>,
    next: usize,
    pending: Vec<Fragment>,
    first: usize,
    first_key: Option<Vec<usize>>,
    pending_ops: usize,
    cut: Option<(usize, u64)>,
    failed: bool,
    stats: Stats,
}

#[derive(Default)]
struct Stats {
    linked: usize,
    reused: usize,
    recorded: usize,
    fused: usize,
    source_linkable: usize,
    source_preencoded: usize,
    timestamp_sources: usize,
    scene_sources: usize,
    window_sources: usize,
    oversize_sources: usize,
    linked_preencoded: usize,
    grouped_recordings: usize,
    max_group_members: usize,
    fused_timestamp_sources: usize,
    record_wall_ns: u64,
}

impl Stats {
    fn sources(original: &[Program]) -> Self {
        let mut stats = Self::default();
        if platform::frame_trace::configured() {
            for program in original {
                let source = &program.0.source;
                stats.source_linkable += usize::from(program.needs_linking());
                stats.source_preencoded +=
                    usize::from(matches!(program.0.product, Product::Ready(_)));
                stats.timestamp_sources += usize::from(source.timestamp_count != 0);
                stats.scene_sources += usize::from(source.metadata().has_scene);
                stats.window_sources += usize::from(source.window_extent.is_some());
                stats.oversize_sources += usize::from(source.ops.len() > MAX_OPS);
            }
        }
        stats
    }
}

impl<'a> OrderedBatch<'a> {
    pub fn new(device: &mut Device, original: &'a [Program]) -> Result<Self, Error> {
        device.retire_for_linking()?;
        Ok(Self {
            original,
            selected: Vec::new(),
            next: 0,
            pending: Vec::new(),
            first: 0,
            first_key: None,
            pending_ops: 0,
            cut: None,
            failed: false,
            stats: Stats::sources(original),
        })
    }

    pub fn link(
        &mut self,
        device: &Device,
        index: usize,
        transfers: &[super::AliasTransfer<'_>],
        launches: &[super::LaunchMaterials],
    ) -> Result<bool, Error> {
        let result = self.link_next(device, index, transfers, launches);
        self.failed |= result.is_err();
        result
    }

    fn check_cut(&self, device: &Device) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Invalid("ordered batch linking failed"));
        }
        if let Some((index, revision)) = self.cut {
            if !Arc::ptr_eq(&self.original[index].0.ctx, device.context()) {
                return Err(Error::WrongDevice);
            }
            // The whole alias selection belongs to the same live map cut.
            if revision != device.maps.revision() {
                return Err(Error::StaleMapping);
            }
        }
        Ok(())
    }

    fn link_next(
        &mut self,
        device: &Device,
        index: usize,
        transfers: &[super::AliasTransfer<'_>],
        launches: &[super::LaunchMaterials],
    ) -> Result<bool, Error> {
        self.check_cut(device)?;
        let original = self
            .original
            .get(index)
            .filter(|_| index >= self.next)
            .ok_or(Error::Invalid("ordered batch index"))?;
        let preencoded = matches!(original.0.product, Product::Ready(_));
        let linked = device.link_ordered(original, transfers, launches)?;
        self.cut.get_or_insert((index, device.maps.revision()));
        if self.next != index {
            self.flush(device)?;
            self.selected
                .extend_from_slice(&self.original[self.next..index]);
        }
        self.next = index + 1;
        self.stats.linked += 1;
        self.stats.linked_preencoded += usize::from(preencoded);
        match linked {
            Linked::Cached(program) => {
                self.flush(device)?;
                self.selected.push(program);
                self.stats.reused += 1;
                Ok(true)
            }
            Linked::New(fragment, key) => {
                let count = fragment.op_count();
                let standalone = !fragment.can_group() || count > MAX_OPS;
                if standalone
                    || self.pending.len() == MAX_FRAGMENTS
                    || self.pending_ops + count > MAX_OPS
                {
                    self.flush(device)?;
                }
                if self.pending.is_empty() {
                    self.first = index;
                    self.first_key = key;
                }
                self.pending_ops += count;
                self.pending.push(fragment);
                if standalone {
                    self.flush(device)?;
                }
                Ok(false)
            }
        }
    }

    fn flush(&mut self, device: &Device) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let members = self.pending.len();
        self.stats.max_group_members = self.stats.max_group_members.max(members);
        if members > 1 {
            self.stats.grouped_recordings += 1;
            self.stats.fused_timestamp_sources += self
                .pending
                .iter()
                .filter(|fragment| fragment.source.timestamp_count != 0)
                .count();
        }
        let first = self.pending.remove(0);
        let tail = if self.pending.is_empty() {
            Box::default()
        } else {
            self.stats.fused += self.pending.len() + 1;
            self.pending.drain(..).collect()
        };
        let fused = !tail.is_empty();
        let begin = platform::frame_trace::configured().then(platform::frame_trace::now_ns);
        let program = Compiled::build_streams(
            device.context(),
            first,
            tail,
            device.maps.revision(),
            device.timestamps.as_ref().map(|clock| &clock.engine),
            Some(&device.native_tapes),
        )?;
        if let Some(begin) = begin {
            self.stats.record_wall_ns += platform::frame_trace::now_ns().saturating_sub(begin);
        }
        if let Some(key) = self.first_key.take()
            && !fused
            && program.0.encoding()?.generated_use().is_none()
            && let Product::Linking(cache) = &self.original[self.first].0.product
        {
            cache.insert(key, &program)?;
        }
        self.stats.recorded += 1;
        self.pending_ops = 0;
        self.selected.push(program);
        Ok(())
    }

    pub fn finish(mut self, device: &Device) -> Result<LinkedBatch<'a>, Error> {
        self.check_cut(device)?;
        let programs = if self.next == 0 {
            Cow::Borrowed(self.original)
        } else {
            self.flush(device)?;
            self.selected.extend_from_slice(&self.original[self.next..]);
            Cow::Owned(self.selected)
        };
        Ok(LinkedBatch {
            programs,
            logical: self.original.len(),
            stats: self.stats,
        })
    }
}

/// The linked product cannot escape as a guest-addressable logical program.
pub struct LinkedBatch<'a> {
    programs: Cow<'a, [Program]>,
    logical: usize,
    stats: Stats,
}

impl LinkedBatch<'_> {
    pub fn submit(&self, device: &mut Device) -> Result<Submission, Error> {
        self.submit_after(device, None)
    }

    pub fn submit_after(
        &self,
        device: &mut Device,
        producer: Option<&Submission>,
    ) -> Result<Submission, Error> {
        self.submit_after_releasing(device, producer, &[])
    }

    pub fn submit_after_releasing(
        &self,
        device: &mut Device,
        producer: Option<&Submission>,
        raw: &[crate::PhysicalSlice],
    ) -> Result<Submission, Error> {
        let receipt = device.submit_after_releasing(&self.programs, producer, raw)?;
        self.accepted(&receipt);
        Ok(receipt)
    }

    pub fn submit_seeded(
        &self,
        device: &mut Device,
        seed: Option<Program>,
    ) -> Result<Submission, Error> {
        let receipt = if let Some(seed) = seed {
            let mut seeded = Vec::with_capacity(self.programs.len() + 1);
            seeded.push(seed);
            seeded.extend_from_slice(&self.programs);
            device.submit(&seeded)?
        } else {
            device.submit(&self.programs)?
        };
        self.accepted(&receipt);
        Ok(receipt)
    }
}
