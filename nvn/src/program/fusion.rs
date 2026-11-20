//! Physical grouping of already linked fragments within one issue cut.
use super::{Compiled, Product, Source, stream::Stream};
use crate::{
    Device, Error, PhysicalSlice, Program, Readback, Submission, commands::Op, context::Context,
};
use std::{borrow::Cow, sync::Arc};

const MAX_FRAGMENTS: usize = 32;
const MAX_OPS: usize = 128;

pub(super) struct Fragment {
    pub source: Arc<Source>,
    pub bridges: Vec<(usize, Vec<Op>)>,
    pub launches: Vec<Op>,
}

impl Fragment {
    pub fn stream<'a>(&'a self, ctx: &'a Context) -> Stream<'a> {
        Stream {
            ctx,
            source: &self.source,
            bridges: &self.bridges,
            launches: &self.launches,
        }
    }

    fn op_count(&self) -> usize {
        self.source.ops.len() + self.bridges.iter().map(|(_, ops)| ops.len()).sum::<usize>()
    }

    fn can_group(&self) -> bool {
        self.source.timestamp_count == 0
            && !self.source.has_scene
            && self.source.window_extent.is_none()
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
    stats: Stats,
}

#[derive(Default)]
struct Stats {
    linked: usize,
    reused: usize,
    recorded: usize,
    fused: usize,
}

impl<'a> OrderedBatch<'a> {
    pub fn new(original: &'a [Program]) -> Self {
        Self {
            original,
            selected: Vec::new(),
            next: 0,
            pending: Vec::new(),
            first: 0,
            first_key: None,
            pending_ops: 0,
            stats: Stats::default(),
        }
    }

    pub fn link(
        &mut self,
        device: &Device,
        index: usize,
        transfers: &[super::AliasTransfer<'_>],
        launches: &[super::LaunchMaterials],
    ) -> Result<bool, Error> {
        let original = self
            .original
            .get(index)
            .filter(|_| index >= self.next)
            .ok_or(Error::Invalid("ordered batch index"))?;
        if self.next != index {
            self.flush(device)?;
            self.selected
                .extend_from_slice(&self.original[self.next..index]);
        }
        self.next = index + 1;
        self.stats.linked += 1;
        match device.link_ordered(original, transfers, launches)? {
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
        let first = self.pending.remove(0);
        let tail = if self.pending.is_empty() {
            Box::default()
        } else {
            self.stats.fused += self.pending.len() + 1;
            self.pending.drain(..).collect()
        };
        let fused = !tail.is_empty();
        let program = Compiled::build_streams(
            device.context(),
            first.source,
            first.bridges,
            first.launches,
            tail,
            device.maps.revision,
            device.timestamps.as_ref().map(|clock| &clock.engine),
        )?;
        if let Some(key) = self.first_key.take()
            && !fused
            && let Product::Material(cache) = &self.original[self.first].0.product
        {
            cache.insert(key, &program)?;
        }
        self.stats.recorded += 1;
        self.pending_ops = 0;
        self.selected.push(program);
        Ok(())
    }

    pub fn finish(mut self, device: &Device) -> Result<LinkedBatch<'a>, Error> {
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
    fn accepted(&self, receipt: &Submission, physical: usize) {
        if self.stats.linked != 0 {
            platform::frame_trace::event(
                "nvn_ordered_batch",
                format_args!(
                    "batch={} logical={} physical={physical} linked={} reused={} recorded={} fused_members={}",
                    receipt.value(),
                    self.logical,
                    self.stats.linked,
                    self.stats.reused,
                    self.stats.recorded,
                    self.stats.fused,
                ),
            );
        }
    }

    pub fn submit(&self, device: &mut Device) -> Result<Submission, Error> {
        let receipt = device.submit(&self.programs)?;
        self.accepted(&receipt, self.programs.len());
        Ok(receipt)
    }

    pub fn submit_observed(
        &mut self,
        device: &mut Device,
        seed: Option<Program>,
        sources: &[&[PhysicalSlice]],
        host_writes: &[PhysicalSlice],
    ) -> Result<(Submission, Vec<Readback>), Error> {
        let physical = self.programs.len();
        if let Some(seed) = seed {
            self.programs.to_mut().insert(0, seed);
        }
        let result = device.submit_observed(&self.programs, sources, host_writes)?;
        self.accepted(&result.0, physical);
        Ok(result)
    }
}
