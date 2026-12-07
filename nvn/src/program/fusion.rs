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
                    Op::TileTransfer(_) => 4,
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
    pub report_cuts: Box<[super::observation::ReportSelection]>,
}

pub(super) enum FragmentSpec {
    Ready(Fragment),
    Deferred(DeferredLink),
}

fn op_readonly_buffers(op: &Op) -> bool {
    match op {
        Op::Launch(l) => l.draw().is_some() && !l.shader_storage_writes(),
        Op::Clear(_)
        | Op::ColorMask(_)
        | Op::StencilMask(_)
        | Op::ClearTexture(_)
        | Op::CopyImage(_)
        | Op::InitializeImage(_) => true,
        Op::Barrier(b) => !b.global_scope(),
        _ => false,
    }
}

pub(super) fn source_is_readonly_buffers(source: &Source) -> bool {
    source.metadata().buffer_writers == 0 && source.ops.iter().all(op_readonly_buffers)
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
                    + d.transfers.len() * 4
            }
        }
    }

    pub(super) fn is_readonly_buffers(&self) -> bool {
        match self {
            Self::Ready(f) => {
                f.bridges.is_empty()
                    && f.report_cuts.is_empty()
                    && !f.gate.is_some()
                    && source_is_readonly_buffers(&f.source)
                    && f.launches.iter().all(op_readonly_buffers)
            }
            Self::Deferred(d) => {
                d.transfers.is_empty()
                    && d.report_cuts.is_empty()
                    && !d.program.0.gate.is_some()
                    && source_is_readonly_buffers(&d.program.0.source)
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
    readonly_entry_published: bool,
    readonly_entry_barrier: Option<Program>,
    failed: bool,
    summary: LogicalSummary,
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
            readonly_entry_published: false,
            readonly_entry_barrier: None,
            failed: false,
            summary: LogicalSummary::default(),
        })
    }

    pub fn append(
        &mut self,
        device: &Device,
        original: &Program,
        transfers: &[super::AliasTransfer<'_>],
    ) -> Result<bool, Error> {
        self.append_observed(device, original, transfers, &[])
    }

    /// Hints from previously blocked native reads select original report cuts.
    /// Completion, last-touch proof and CPU authority are checked at submission.
    pub fn append_observed(
        &mut self,
        device: &Device,
        original: &Program,
        transfers: &[super::AliasTransfer<'_>],
        report_demands: &[crate::PhysicalSlice],
    ) -> Result<bool, Error> {
        match self.append_inner(device, original, transfers, report_demands) {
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
        self.readonly_entry_published = false;
        self.waits.push((self.recording.len(), producer));
        Ok(())
    }

    /// Owned variant that offloads `r.insert_alias` onto `RecordingPool` worker threads.
    pub fn append_observed_owned(
        &mut self,
        device: &Device,
        original: &Program,
        transfers: Vec<crate::tiling::OwnedAliasTransfer>,
        report_demands: &[crate::PhysicalSlice],
    ) -> Result<bool, Error> {
        match self.append_inner_owned(device, original, transfers, report_demands) {
            Ok(reused) => Ok(reused),
            Err(error) => {
                self.failed = true;
                self.recording.drain()?;
                Err(error)
            }
        }
    }

    /// Lend an already-encoded `Program` directly without re-encoding.
    /// Publishes a single `PublishReadonly` entry barrier before the first
    /// `SkipReadonly` pre-encoded chunk in a readonly run, and resets tracking
    /// after any non-readonly program.
    pub fn lend_preencoded(&mut self, device: &Device, original: &Program) -> Result<(), Error> {
        self.lend_preencoded_step(device, original, true)
    }

    fn lend_preencoded_step(
        &mut self,
        device: &Device,
        original: &Program,
        advance_logical: bool,
    ) -> Result<(), Error> {
        self.check_cut(device)?;
        self.flush(device, false)?;
        let readonly = original.0._bridges.is_empty()
            && original.0._launches.is_empty()
            && original.0.tail.is_empty()
            && !original.0.gate.is_some()
            && !original.0.source.ops.is_empty()
            && source_is_readonly_buffers(&original.0.source);
        let skipped_entry = readonly
            && original
                .0
                .encoding()
                .ok()
                .is_some_and(|enc| enc.work.entry_barriers == 0);
        if skipped_entry {
            if !self.readonly_entry_published {
                let barrier = match &self.readonly_entry_barrier {
                    Some(program) => program.clone(),
                    None => {
                        let program = super::Compiled::readonly_entry_barrier(
                            &self.context,
                            device.maps.revision(),
                        )?;
                        self.readonly_entry_barrier = Some(program.clone());
                        program
                    }
                };
                self.recording.lend(barrier);
                self.readonly_entry_published = true;
            }
        } else if !readonly {
            self.readonly_entry_published = false;
        }
        if advance_logical {
            self.logical += 1;
        }
        self.summary.observe_program(original);
        self.recording.lend(original.clone());
        Ok(())
    }

    /// Scene programs (`Op::Scene`) hold single-use temporal frame leases and are
    /// already encoded (`Product::Ready`); re-encoding them would rerun `SceneOp::record`
    /// for the same live epoch. Compile any leading alias transfers separately first.
    fn lend_scene_program(
        &mut self,
        device: &Device,
        original: &Program,
        transfers: &[super::AliasTransfer<'_>],
        report_demands: &[crate::PhysicalSlice],
    ) -> Result<(), Error> {
        let program = &original.0;
        if !Arc::ptr_eq(&self.context, &program.ctx) {
            return Err(Error::WrongDevice);
        }
        if !matches!(program.product, super::Product::Ready(_))
            || !program._bridges.is_empty()
            || !program.tail.is_empty()
            || transfers
                .last()
                .is_some_and(|t| t.before >= program.source.ops.len())
            || transfers.windows(2).any(|w| w[0].before > w[1].before)
            || (!program.owns_predicate_selection() && !program._launches.is_empty())
        {
            return Err(Error::Invalid("invalid native alias positions"));
        }
        program.validate(&device.maps)?;
        if original.has_observation_writes()
            && !super::observation::report_nominations(program, report_demands).is_empty()
        {
            return Err(Error::Invalid(
                "scene program cannot be re-encoded for report cuts",
            ));
        }
        if !transfers.is_empty() {
            let prefix = device.compile(|r| {
                for transfer in transfers {
                    r.insert_alias(transfer, crate::tiling::AliasFootprint::ORDERED_ALIAS_PLAN)?;
                }
                Ok(())
            })?;
            if !prefix.0.source.ops.is_empty() {
                self.lend_preencoded_step(device, &prefix, false)?;
            }
        }
        self.lend_preencoded_step(device, original, true)
    }

    fn append_inner_owned(
        &mut self,
        device: &Device,
        original: &Program,
        transfers: Vec<crate::tiling::OwnedAliasTransfer>,
        report_demands: &[crate::PhysicalSlice],
    ) -> Result<bool, Error> {
        self.check_cut(device)?;
        if transfers.is_empty()
            && matches!(original.0.product, super::Product::Ready(_))
            && (report_demands.is_empty()
                || !original.has_observation_writes()
                || super::observation::report_nominations(&original.0, report_demands).is_empty())
        {
            self.lend_preencoded(device, original)?;
            return Ok(false);
        }
        if original.has_scene_ops() {
            let borrowed: Vec<_> = transfers
                .iter()
                .map(crate::tiling::OwnedAliasTransfer::as_transfer)
                .collect();
            self.lend_scene_program(device, original, &borrowed, report_demands)?;
            return Ok(false);
        }
        let prepared = device.prepare_link_ordered(original, transfers, report_demands)?;
        self.cut.get_or_insert_with(|| device.maps.revision());
        match prepared {
            PreparedLink::Cached(program) => {
                self.flush(device, false)?;
                self.readonly_entry_published = false;
                self.logical += 1;
                self.summary.observe_program(&program);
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
        report_demands: &[crate::PhysicalSlice],
    ) -> Result<bool, Error> {
        self.check_cut(device)?;
        if transfers.is_empty()
            && matches!(original.0.product, super::Product::Ready(_))
            && (report_demands.is_empty()
                || !original.has_observation_writes()
                || super::observation::report_nominations(&original.0, report_demands).is_empty())
        {
            self.lend_preencoded(device, original)?;
            return Ok(false);
        }
        if original.has_scene_ops() {
            self.lend_scene_program(device, original, transfers, report_demands)?;
            return Ok(false);
        }
        let linked = device.link_ordered(original, transfers, report_demands)?;
        self.cut.get_or_insert_with(|| device.maps.revision());
        match linked {
            Linked::Cached(program) => {
                self.flush(device, false)?;
                self.readonly_entry_published = false;
                self.logical += 1;
                self.summary.observe_program(&program);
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
                capacity.group_fragments.clamp(24, 32),
                capacity.group_operations.max(1024),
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
        self.summary.observe_program(original);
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
                        FragmentSpec::Deferred(deferred) => {
                            super::encodings::Encodings::key(deferred.report_cuts.clone())
                        }
                        FragmentSpec::Ready(_) => return None,
                    },
                };
                Some((program, key))
            });
        let group = recording::Group { first, tail };
        let independent = group.can_record_independently();
        let group_readonly = cache.is_none() && independent && group.is_readonly_buffers();
        let entry_mode = if self.readonly_entry_published && group_readonly {
            super::stream::EntryBarrierMode::SkipReadonly
        } else if !tail_cut && group_readonly {
            self.readonly_entry_published = true;
            super::stream::EntryBarrierMode::PublishReadonly
        } else {
            self.readonly_entry_published = false;
            super::stream::EntryBarrierMode::Normal
        };
        // Defer CB-tail query/report flushes for non-cached multi-group batches so
        // consecutive CBs share one coalesced WAIT copy + report dispatch instead of
        // draining the GPU at every parallel slice boundary.
        let multi_group = !tail_cut || self.recording.len() != 0;
        let defer_tail_outputs = cache.is_none() && multi_group;
        if let Some(pool) = self.pool.as_deref().filter(|_| independent) {
            self.recording.offer(
                device,
                pool,
                group,
                cache,
                tail_cut,
                defer_tail_outputs,
                entry_mode,
            )?;
        } else {
            let reason = if independent {
                recording::Inline::NoPool
            } else {
                recording::Inline::OrderedState
            };
            let (program, released) = self.recording.record_inline(
                device,
                group,
                reason,
                cache,
                tail_cut,
                defer_tail_outputs,
                entry_mode,
            )?;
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
        let logical_summary = std::mem::take(&mut self.summary);
        Ok(BatchRecording {
            batch: self,
            logical_summary,
        })
    }
}

/// Logical metadata accumulated on `nvn-queue-progr` while building an
/// `OrderedBatch`, so `BatchRecording` can be handed to `nvn-submit` without
/// draining `ordered_encoding` jobs on the queue thread.
#[derive(Default)]
struct LogicalSummary {
    event_addresses: Vec<u64>,
    write_surfaces: Vec<crate::Surface>,
    timestamp_spans: Vec<crate::allocation::Span>,
    writes_host_imported: bool,
    has_scene: bool,
}

impl LogicalSummary {
    fn observe_program(&mut self, program: &Program) {
        if let Some(addr) = program.event_signal_address() {
            self.event_addresses.push(addr);
        }
        for access in program.texture_writes() {
            self.write_surfaces.push(access.surface.clone());
        }
        for span in program.timestamp_destinations() {
            self.timestamp_spans.push(span.clone());
        }
        if !self.writes_host_imported && crate::device::writes_host_imported_ops(program.0.ops()) {
            self.writes_host_imported = true;
        }
        self.has_scene |= program.has_scene_ops();
    }
}

pub(crate) struct RecordingSummary {
    pub empty: bool,
    pub event_addresses: Vec<u64>,
    pub write_surfaces: Vec<crate::Surface>,
    pub released_timestamps: Vec<u64>,
    pub writes_host_imported: bool,
    pub has_scene: bool,
    pub tail_host_raw_released: bool,
}

/// Owns the original groups, recording pool and ordered cache publications.
#[must_use]
pub struct BatchRecording {
    batch: OrderedBatch,
    logical_summary: LogicalSummary,
}

impl BatchRecording {
    pub(crate) fn waits(&self) -> &[(usize, Submission)] {
        &self.batch.waits
    }

    pub(crate) fn summary(
        &self,
        host_timestamps: &crate::device::HostTimestampDemand,
        leading_seed: Option<&Program>,
    ) -> RecordingSummary {
        let mut released_timestamps = Vec::new();
        if !host_timestamps.is_empty() {
            let mut spans: Vec<&crate::allocation::Span> = Vec::new();
            for span in leading_seed
                .into_iter()
                .flat_map(Program::timestamp_destinations)
                .chain(self.logical_summary.timestamp_spans.iter())
            {
                if span.len == 16
                    && host_timestamps.contains(span)
                    && !spans.iter().any(|prior| prior.overlaps(span))
                {
                    spans.push(span);
                    released_timestamps.push(span.buffer.address + span.offset);
                }
            }
        }
        let mut event_addresses = self.logical_summary.event_addresses.clone();
        if let Some(seed) = leading_seed
            && let Some(addr) = seed.event_signal_address()
        {
            event_addresses.insert(0, addr);
        }
        let writes_host_imported = self.logical_summary.writes_host_imported
            || leading_seed.is_some_and(|s| crate::device::writes_host_imported_ops(s.0.ops()));
        let has_scene =
            self.logical_summary.has_scene || leading_seed.is_some_and(Program::has_scene_ops);
        let empty = self.batch.recording.len() == 0 && leading_seed.is_none();
        RecordingSummary {
            empty,
            event_addresses,
            write_surfaces: self.logical_summary.write_surfaces.clone(),
            released_timestamps,
            writes_host_imported,
            has_scene,
            tail_host_raw_released: self.batch.recording.tail_host_raw_released && !empty,
        }
    }

    /// Hand this sealed recording directly to `nvn-submit` so `drain()` +
    /// `compile_deferred()` + `vkQueueSubmit2` all run off `nvn-queue-progr`.
    pub fn submit_after_releasing_seeded(
        self,
        device: &mut Device,
        producer: Option<&Submission>,
        raw: &[crate::PhysicalSlice],
        blocked: usize,
        leading_seed: Option<Program>,
    ) -> Result<Submission, Error> {
        device.submit_recording_after_releasing_seeded(self, producer, raw, blocked, leading_seed)
    }

    pub fn finish(self) -> Result<LinkedBatch, Error> {
        let mut batch = self.batch;
        batch.recording.drain()?;
        let has_deferred = batch.recording.programs.iter().any(|program| {
            program
                .0
                .encoding()
                .ok()
                .is_some_and(|enc| enc.has_deferred_outputs())
        });
        if !has_deferred {
            return Ok(LinkedBatch {
                programs: batch.recording.programs,
                waits: batch.waits,
                tail_host_raw_released: batch.recording.tail_host_raw_released,
            });
        }
        let revision = batch.cut.unwrap_or(0);
        let orig_programs = std::mem::take(&mut batch.recording.programs);
        let orig_waits = std::mem::take(&mut batch.waits);
        let mut wait_iter = orig_waits.into_iter().peekable();
        let mut out_programs = Vec::with_capacity(orig_programs.len() + 2);
        let mut out_waits = Vec::new();
        let mut pending: Option<super::outputs::Deferred> = None;
        for (orig_idx, program) in orig_programs.into_iter().enumerate() {
            let mut has_wait_here = false;
            while wait_iter.peek().is_some_and(|(idx, _)| *idx == orig_idx) {
                has_wait_here = true;
                if let Some(deferred) = pending.take() {
                    out_programs.push(super::outputs::compile_deferred(
                        &batch.context,
                        deferred,
                        false,
                        revision,
                    )?);
                }
                let (_, sub) = wait_iter.next().unwrap();
                out_waits.push((out_programs.len(), sub));
            }
            if !has_wait_here
                && let Some(deferred) = pending.as_ref()
                && program.0.observes_deferred(deferred.writes())
            {
                let deferred = pending.take().unwrap();
                out_programs.push(super::outputs::compile_deferred(
                    &batch.context,
                    deferred,
                    false,
                    revision,
                )?);
            }
            let next_deferred = program
                .0
                .encoding()
                .ok()
                .and_then(|enc| enc.take_deferred_outputs());
            out_programs.push(program);
            if let Some(next) = next_deferred {
                match &mut pending {
                    Some(acc) => acc.merge(next),
                    None => pending = Some(next),
                }
            }
        }
        for (_, sub) in wait_iter {
            if let Some(deferred) = pending.take() {
                out_programs.push(super::outputs::compile_deferred(
                    &batch.context,
                    deferred,
                    false,
                    revision,
                )?);
            }
            out_waits.push((out_programs.len(), sub));
        }
        if let Some(deferred) = pending.take() {
            out_programs.push(super::outputs::compile_deferred(
                &batch.context,
                deferred,
                batch.recording.tail_host_raw_released,
                revision,
            )?);
        }
        Ok(LinkedBatch {
            programs: out_programs,
            waits: out_waits,
            tail_host_raw_released: batch.recording.tail_host_raw_released,
        })
    }
}

/// The linked product cannot escape as a guest-addressable logical program.
pub struct LinkedBatch {
    pub(crate) programs: Vec<Program>,
    pub(crate) waits: Vec<(usize, Submission)>,
    pub(crate) tail_host_raw_released: bool,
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
