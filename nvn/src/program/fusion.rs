//! Physical grouping of already linked fragments within one issue cut.
use super::{LaunchOps, Source, stream::Stream};
use crate::{CommandCapacity, Device, Error, Program, RecordingPool, Submission, commands::Op};
use std::sync::Arc;

mod recording;

pub(super) struct Fragment {
    pub source: Arc<Source>,
    pub bridges: Vec<(usize, Vec<Op>)>,
    pub launches: LaunchOps,
    pub gate: crate::predicate::Gates,
    pub report_cuts: Box<[super::observation::ReportSelection]>,
}

impl Fragment {
    pub fn stream(&self) -> Stream<'_> {
        Stream {
            source: &self.source,
            bridges: &self.bridges,
            launches: &self.launches,
            gate: &self.gate,
            report_cuts: &self.report_cuts,
        }
    }

    fn op_count(&self) -> usize {
        self.source
            .ops
            .len()
            .saturating_sub(self.gate.skipped_count())
            + self.gate.prelude_count()
            + self
                .bridges
                .iter()
                .flat_map(|(_, ops)| ops.iter())
                .map(|op| match op {
                    Op::TileTransfer(_) => 64,
                    Op::CopyImage(_) => 4,
                    _ => 1,
                })
                .sum::<usize>()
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

pub(super) struct DeferredLink {
    pub program: Program,
    pub transfers: Vec<crate::tiling::OwnedAliasTransfer>,
    pub launches: Vec<super::LaunchMaterials>,
    pub report_cuts: Box<[super::observation::ReportSelection]>,
}

pub(super) enum FragmentSpec {
    Ready(Fragment),
    Deferred(DeferredLink),
}

impl FragmentSpec {
    pub(super) fn source(&self) -> &Source {
        match self {
            Self::Ready(f) => &f.source,
            Self::Deferred(d) => &d.program.0.source,
        }
    }

    pub(super) fn op_count(&self) -> usize {
        match self {
            Self::Ready(f) => f.op_count(),
            Self::Deferred(d) => {
                d.program
                    .0
                    .source
                    .ops
                    .len()
                    .saturating_sub(d.program.0.gate.skipped_count())
                    + d.program.0.gate.prelude_count()
                    + d.transfers
                        .iter()
                        .map(|t| if t.replica.is_some() { 4 } else { 64 })
                        .sum::<usize>()
            }
        }
    }

    pub(super) fn resolve(self, prep: &crate::preparation::Shared) -> Result<Fragment, Error> {
        match self {
            Self::Ready(f) => Ok(f),
            Self::Deferred(d) => super::ordered::link_variant_shared(prep, d),
        }
    }
}

pub(super) enum CacheKey {
    Ready(super::encodings::Key),
    Deferred,
}

pub(super) enum Linked {
    Cached(Program),
    New(Fragment, Option<super::encodings::Key>),
}

pub(super) enum PreparedLink {
    Cached(Program),
    Deferred(DeferredLink, Option<CacheKey>),
}

/// Build in logical order, preserving any existing physical encodings.
/// A pending run has no Vulkan allocation yet.
pub struct OrderedBatch {
    context: Arc<crate::context::Context>,
    pool: Option<Arc<RecordingPool>>,
    recording: recording::Ordered,
    logical: usize,
    pending: Vec<FragmentSpec>,
    first_cache: Option<(Program, CacheKey)>,
    pending_ops: usize,
    cut: Option<u64>,
    waits: Vec<(usize, Submission)>,
    failed: bool,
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

    /// Owned variant that offloads `Launch::bind_materials` and `r.insert_alias`
    /// onto `RecordingPool` worker threads when a pool is present.
    pub fn append_observed_owned(
        &mut self,
        device: &Device,
        original: &Program,
        transfers: Vec<crate::tiling::OwnedAliasTransfer>,
        launches: Vec<super::LaunchMaterials>,
        report_demands: &[crate::PhysicalSlice],
    ) -> Result<bool, Error> {
        match self.append_inner_owned(device, original, transfers, launches, report_demands) {
            Ok(reused) => Ok(reused),
            Err(error) => {
                self.failed = true;
                self.recording.drain()?;
                Err(error)
            }
        }
    }

    fn append_inner_owned(
        &mut self,
        device: &Device,
        original: &Program,
        transfers: Vec<crate::tiling::OwnedAliasTransfer>,
        launches: Vec<super::LaunchMaterials>,
        report_demands: &[crate::PhysicalSlice],
    ) -> Result<bool, Error> {
        self.check_cut(device)?;
        if transfers.is_empty() && !original.needs_linking() {
            self.flush(device, false)?;
            self.logical += 1;
            self.recording.lend(original.clone());
            return Ok(false);
        }
        let prepared =
            device.prepare_link_ordered(original, transfers, launches, report_demands)?;
        self.cut.get_or_insert_with(|| device.maps.revision());
        match prepared {
            PreparedLink::Cached(program) => {
                self.flush(device, false)?;
                self.logical += 1;
                self.recording.lend(program);
                Ok(true)
            }
            PreparedLink::Deferred(deferred, key) => {
                let spec = FragmentSpec::Deferred(deferred);
                self.push_spec(device, original, spec, key)
            }
        }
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
        if transfers.is_empty() && !original.needs_linking() {
            self.flush(device, false)?;
            self.logical += 1;
            self.recording.lend(original.clone());
            return Ok(false);
        }
        let linked = device.link_ordered(original, transfers, launches, report_demands)?;
        self.cut.get_or_insert_with(|| device.maps.revision());
        match linked {
            Linked::Cached(program) => {
                self.flush(device, false)?;
                self.logical += 1;
                self.recording.lend(program);
                Ok(true)
            }
            Linked::New(fragment, key) => {
                let spec = FragmentSpec::Ready(fragment);
                self.push_spec(device, original, spec, key.map(CacheKey::Ready))
            }
        }
    }

    fn push_spec(
        &mut self,
        device: &Device,
        original: &Program,
        spec: FragmentSpec,
        key: Option<CacheKey>,
    ) -> Result<bool, Error> {
        let capacity = CommandCapacity::current();
        let (max_fragments, max_operations) = if self.pool.is_some() {
            (
                capacity.group_fragments.clamp(8, 12),
                capacity.group_operations.max(384),
            )
        } else {
            (
                capacity.group_fragments.max(128),
                capacity.group_operations.max(2048),
            )
        };
        let count = spec.op_count();
        let standalone = !spec.source().can_group() || count > max_operations;
        let fragments_full = self.pending.len() >= max_fragments;
        let operations_full = self.pending_ops + count > max_operations;
        if standalone || fragments_full || operations_full {
            self.flush(device, false)?;
        }
        if self.pending.is_empty() {
            self.first_cache = key.map(|key| (original.clone(), key));
        }
        self.pending_ops += count;
        self.pending.push(spec);
        self.logical += 1;
        if standalone {
            self.flush(device, false)?;
        }
        Ok(false)
    }

    fn flush(&mut self, device: &Device, tail_cut: bool) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let first = self.pending.remove(0);
        let tail = if self.pending.is_empty() {
            Box::default()
        } else {
            self.pending.drain(..).collect()
        };
        let fused = !tail.is_empty();
        let cache = self
            .first_cache
            .take()
            .filter(|_| !fused)
            .and_then(|(program, key)| {
                let key = match key {
                    CacheKey::Ready(key) => key,
                    CacheKey::Deferred => match &first {
                        FragmentSpec::Deferred(deferred) => super::encodings::Encodings::key(
                            &deferred.launches,
                            deferred.report_cuts.clone(),
                        ),
                        FragmentSpec::Ready(_) => return None,
                    },
                };
                Some((program, key))
            });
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
            let (program, released) = self
                .recording
                .record_inline(device, group, reason, cache, tail_cut)?;
            self.recording.lend_with_release(program, released);
        }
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
        batch.recording.drain()?;
        Ok(LinkedBatch {
            programs: batch.recording.programs,
            waits: batch.waits,
            tail_host_raw_released: batch.recording.tail_host_raw_released,
        })
    }
}

/// The linked product cannot escape as a guest-addressable logical program.
pub struct LinkedBatch {
    programs: Vec<Program>,
    waits: Vec<(usize, Submission)>,
    tail_host_raw_released: bool,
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
        let tail_released = self.tail_host_raw_released && !self.programs.is_empty();
        if let Some(seed) = leading_seed {
            let mut programs = Vec::with_capacity(self.programs.len() + 1);
            programs.push(seed);
            programs.extend_from_slice(&self.programs);
            let waits: Vec<_> = self
                .waits
                .iter()
                .map(|(index, sub)| (*index + 1, sub.clone()))
                .collect();
            device.submit_after_releasing_with_tail_release(
                &programs,
                producer,
                &waits,
                raw,
                blocked,
                tail_released,
            )
        } else {
            device.submit_after_releasing_with_tail_release(
                &self.programs,
                producer,
                &self.waits,
                raw,
                blocked,
                tail_released,
            )
        }
    }

    pub fn submit_seeded(
        &self,
        device: &mut Device,
        seed: Option<Program>,
    ) -> Result<Submission, Error> {
        if !self.waits.is_empty() {
            return Err(Error::Invalid("seeded submission has ordered waits"));
        }
        if let Some(seed) = seed {
            let mut seeded = Vec::with_capacity(self.programs.len() + 1);
            seeded.push(seed);
            seeded.extend_from_slice(&self.programs);
            device.submit(&seeded)
        } else {
            device.submit(&self.programs)
        }
    }
}
