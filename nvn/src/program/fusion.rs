//! Physical grouping of already linked fragments within one issue cut.
use super::{LaunchOps, Product, Source, stream::Stream};
use crate::{CommandCapacity, Device, Error, Program, RecordingPool, Submission, commands::Op};
use std::sync::Arc;

mod recording;
mod report;

pub(super) struct Fragment {
    pub source: Arc<Source>,
    pub bridges: Vec<(usize, Vec<Op>)>,
    pub launches: LaunchOps,
    pub gate: Option<crate::predicate::Binding>,
    pub report_cuts: Box<[super::observation::ReportSelection]>,
}

impl Fragment {
    pub fn stream(&self) -> Stream<'_> {
        Stream {
            source: &self.source,
            bridges: &self.bridges,
            launches: &self.launches,
            gate: self.gate.as_ref(),
            report_cuts: &self.report_cuts,
        }
    }

    fn op_count(&self) -> usize {
        self.source.ops.len()
            + usize::from(
                self.gate
                    .as_ref()
                    .is_some_and(|gate| gate.prelude().is_some()),
            )
            + self.bridges.iter().map(|(_, ops)| ops.len()).sum::<usize>()
    }

    fn owned_encoding_input_bytes(&self) -> usize {
        self.launches.owned_bytes()
            + self.bridges.capacity() * std::mem::size_of::<(usize, Vec<Op>)>()
            + self
                .bridges
                .iter()
                .map(|(_, ops)| ops.capacity() * std::mem::size_of::<Op>())
                .sum::<usize>()
    }
}

pub(super) enum Linked {
    Cached(Program),
    New(Fragment, Option<super::ordered::Key>),
}

/// Build in logical order, preserving any existing physical encodings.
/// A pending run has no Vulkan allocation yet.
pub struct OrderedBatch {
    context: Arc<crate::context::Context>,
    pool: Option<Arc<RecordingPool>>,
    recording: recording::Ordered,
    logical: usize,
    pending: Vec<Fragment>,
    first_cache: Option<(Program, super::ordered::Key)>,
    pending_ops: usize,
    cut: Option<u64>,
    waits: Vec<(usize, Submission)>,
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
    fragment_capacity_cuts: usize,
    operation_capacity_cuts: usize,
    max_group_operations: usize,
    linked_preencoded: usize,
    grouped_recordings: usize,
    max_group_members: usize,
    fused_timestamp_sources: usize,
    record_wall_ns: u64,
    recording: recording::Work,
}

impl Stats {
    fn source(&mut self, program: &Program) {
        if platform::frame_trace::configured() {
            let source = &program.0.source;
            self.source_linkable += usize::from(program.needs_linking());
            self.source_preencoded += usize::from(matches!(program.0.product, Product::Ready(_)));
            self.timestamp_sources += usize::from(source.timestamp_count != 0);
            self.scene_sources += usize::from(source.metadata().has_scene);
            self.window_sources += usize::from(source.window_extent.is_some());
            self.oversize_sources +=
                usize::from(source.ops.len() > CommandCapacity::current().group_operations);
        }
    }
}

impl OrderedBatch {
    pub fn new(device: &mut Device, pool: Option<Arc<RecordingPool>>) -> Result<Self, Error> {
        device.retire_for_linking()?;
        Ok(Self {
            context: device.context().clone(),
            pool,
            recording: recording::Ordered::default(),
            logical: 0,
            pending: Vec::new(),
            first_cache: None,
            pending_ops: 0,
            cut: None,
            waits: Vec::new(),
            failed: false,
            stats: Stats::default(),
        })
    }

    pub fn append(
        &mut self,
        device: &Device,
        original: &Program,
        transfers: &[super::AliasTransfer<'_>],
        launches: &[super::LaunchMaterials],
    ) -> Result<bool, Error> {
        self.append_observed(device, original, transfers, launches, &[])
    }

    /// Hints from previously blocked native reads select original report cuts.
    /// Completion, last-touch proof and CPU authority are checked at submission.
    pub fn append_observed(
        &mut self,
        device: &Device,
        original: &Program,
        transfers: &[super::AliasTransfer<'_>],
        launches: &[super::LaunchMaterials],
        report_demands: &[crate::PhysicalSlice],
    ) -> Result<bool, Error> {
        match self.append_inner(device, original, transfers, launches, report_demands) {
            Ok(reused) => Ok(reused),
            Err(error) => {
                self.failed = true;
                // A previously closed group used to encode before this link.
                // Its failure must still win, even when it ran on a worker.
                self.recording.drain()?;
                Err(error)
            }
        }
    }

    fn check_cut(&self, device: &Device) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Invalid("ordered batch linking failed"));
        }
        if !Arc::ptr_eq(&self.context, device.context()) {
            return Err(Error::WrongDevice);
        }
        // The whole alias selection belongs to the same live map cut.
        if self
            .cut
            .is_some_and(|revision| revision != device.maps.revision())
        {
            return Err(Error::StaleMapping);
        }
        Ok(())
    }

    /// Close only the encoding group. Host alias/guard preparation and queue
    /// acceptance remain one transaction around this physical wait position.
    pub fn wait_before(
        &mut self,
        device: &Device,
        index: usize,
        producer: Submission,
    ) -> Result<(), Error> {
        self.check_cut(device)?;
        if index != self.logical {
            return Err(Error::Invalid("ordered wait position"));
        }
        self.flush(device, false)?;
        self.waits.push((self.recording.len(), producer));
        Ok(())
    }

    fn append_inner(
        &mut self,
        device: &Device,
        original: &Program,
        transfers: &[super::AliasTransfer<'_>],
        launches: &[super::LaunchMaterials],
        report_demands: &[crate::PhysicalSlice],
    ) -> Result<bool, Error> {
        self.check_cut(device)?;
        self.stats.source(original);
        if transfers.is_empty() && !original.needs_linking() {
            self.flush(device, false)?;
            self.logical += 1;
            self.recording.lend(original.clone());
            return Ok(false);
        }
        let preencoded = matches!(original.0.product, Product::Ready(_));
        let linked = device.link_ordered(original, transfers, launches, report_demands)?;
        self.cut.get_or_insert_with(|| device.maps.revision());
        self.stats.linked += 1;
        self.stats.linked_preencoded += usize::from(preencoded);
        match linked {
            Linked::Cached(program) => {
                self.flush(device, false)?;
                self.logical += 1;
                self.recording.lend(program);
                self.stats.reused += 1;
                Ok(true)
            }
            Linked::New(fragment, key) => {
                let capacity = CommandCapacity::current();
                let count = fragment.op_count();
                let standalone = !fragment.source.can_group() || count > capacity.group_operations;
                let fragments_full = self.pending.len() == capacity.group_fragments;
                let operations_full = self.pending_ops + count > capacity.group_operations;
                if standalone || fragments_full || operations_full {
                    if !standalone {
                        self.stats.fragment_capacity_cuts += usize::from(fragments_full);
                        self.stats.operation_capacity_cuts += usize::from(operations_full);
                    }
                    self.flush(device, false)?;
                }
                if self.pending.is_empty() {
                    self.first_cache = key.map(|key| (original.clone(), key));
                }
                self.pending_ops += count;
                self.pending.push(fragment);
                self.logical += 1;
                if standalone {
                    self.flush(device, false)?;
                }
                Ok(false)
            }
        }
    }

    fn flush(&mut self, device: &Device, tail_cut: bool) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let members = self.pending.len();
        self.stats.max_group_members = self.stats.max_group_members.max(members);
        self.stats.max_group_operations = self.stats.max_group_operations.max(self.pending_ops);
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
        let cache = self.first_cache.take().filter(|_| !fused);
        let group = recording::Group { first, tail };
        let independent = group.can_record_independently();
        if let Some(pool) = self.pool.as_deref().filter(|_| independent) {
            self.recording.offer(device, pool, group, cache, tail_cut)?;
        } else {
            let reason = if independent {
                recording::Inline::NoPool
            } else {
                recording::Inline::OrderedState
            };
            let program = self
                .recording
                .record_inline(device, group, reason, cache, tail_cut)?;
            self.recording.lend(program);
        }
        self.stats.recorded += 1;
        self.pending_ops = 0;
        Ok(())
    }

    /// Close the physical groups before the issue owner prepares CPU guards.
    /// Scene/window recording has already consumed its ordered host state.
    pub fn seal(mut self, device: &Device) -> Result<BatchRecording, Error> {
        if let Err(error) = self.check_cut(device) {
            self.recording.drain()?;
            return Err(error);
        }
        self.flush(device, true)?;
        Ok(BatchRecording(self))
    }
}

/// Owns the original groups, recording pool and ordered cache publications.
#[must_use]
pub struct BatchRecording(OrderedBatch);

impl BatchRecording {
    pub fn finish(self) -> Result<LinkedBatch, Error> {
        let mut batch = self.0;
        batch.recording.begin_finish();
        batch.recording.drain()?;
        batch.stats.record_wall_ns = batch.recording.work.service_ns;
        batch.stats.recording = batch.recording.work;
        Ok(LinkedBatch {
            programs: batch.recording.programs,
            waits: batch.waits,
            logical: batch.logical,
            stats: batch.stats,
        })
    }
}

/// The linked product cannot escape as a guest-addressable logical program.
pub struct LinkedBatch {
    programs: Vec<Program>,
    waits: Vec<(usize, Submission)>,
    logical: usize,
    stats: Stats,
}

impl LinkedBatch {
    pub fn submit(&self, device: &mut Device) -> Result<Submission, Error> {
        self.submit_after(device, None)
    }

    pub fn submit_after(
        &self,
        device: &mut Device,
        producer: Option<&Submission>,
    ) -> Result<Submission, Error> {
        self.submit_after_releasing(device, producer, &[], 0)
    }

    pub fn submit_after_releasing(
        &self,
        device: &mut Device,
        producer: Option<&Submission>,
        raw: &[crate::PhysicalSlice],
        blocked: usize,
    ) -> Result<Submission, Error> {
        self.submit_after_releasing_seeded(device, producer, raw, blocked, None)
    }

    pub fn submit_after_releasing_seeded(
        &self,
        device: &mut Device,
        producer: Option<&Submission>,
        raw: &[crate::PhysicalSlice],
        blocked: usize,
        leading_seed: Option<Program>,
    ) -> Result<Submission, Error> {
        let receipt = if let Some(seed) = leading_seed {
            let mut programs = Vec::with_capacity(self.programs.len() + 1);
            programs.push(seed);
            programs.extend_from_slice(&self.programs);
            let waits: Vec<_> = self
                .waits
                .iter()
                .map(|(index, sub)| (*index + 1, sub.clone()))
                .collect();
            device.submit_after_releasing(&programs, producer, &waits, raw, blocked)?
        } else {
            device.submit_after_releasing(&self.programs, producer, &self.waits, raw, blocked)?
        };
        self.accepted(&receipt);
        Ok(receipt)
    }

    pub fn submit_seeded(
        &self,
        device: &mut Device,
        seed: Option<Program>,
    ) -> Result<Submission, Error> {
        if !self.waits.is_empty() {
            return Err(Error::Invalid("seeded submission has ordered waits"));
        }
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
