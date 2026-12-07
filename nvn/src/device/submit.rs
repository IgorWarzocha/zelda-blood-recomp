//! Accept retained programs and their deferred query reductions in queue order.
use super::{
    submit_lane::{BatchJob, BatchSource, build_event_points},
    *,
};
use crate::{
    program::BatchRecording,
    timeline::{HostPointsSlot, VerdictSlot},
};
use std::sync::OnceLock;
mod enqueue;
pub(in crate::device) use enqueue::BatchTimestamps;
pub(in crate::device) mod event_points;
mod imports {
    //! Opt-in accounting of the original imported owners in an accepted body.
    use crate::{Program, context::Context};
    use std::collections::HashSet;

    pub(in crate::device) fn accepted(ctx: &Context, batch: u64, programs: &[Program]) {
        const EVENT: &str = "nvn_dma_buf_storage_accepted";
        if ctx.renderer.graphics_storage_dma_buf().is_none()
            || !platform::frame_trace::event_enabled(EVENT)
        {
            return;
        }
        // This was already a diagnostic-only walk. Keep it behind that gate and
        // borrow actual physical owners rather than infer objects from BDA slices.
        // Import credits bound live buffers and allocations, including in-flight
        // old directories; repeated uses do not multiply their object counts.
        let mut slices = HashSet::new();
        let mut buffers = HashSet::new();
        let mut allocations = HashSet::new();
        let (mut uses, mut bytes, mut unique_bytes, mut allocation_bytes) =
            (0u64, 0u64, 0u64, 0u64);
        for range in programs.iter().flat_map(Program::imported_readonly_storage) {
            let span = &range.span;
            let buffer = &span.buffer;
            uses += 1;
            bytes += range.size();
            if slices.insert((buffer.handle, span.offset, range.size())) {
                unique_bytes += range.size();
            }
            buffers.insert(buffer.handle);
            if let Some(raw) = buffer.memory.imported_memory()
                && allocations.insert(raw)
            {
                allocation_bytes += buffer.memory.bytes;
            }
        }
        if uses != 0 {
            platform::frame_trace::event(
                EVENT,
                format_args!(
                    "owner={} batch={batch} uses={uses} declared_bytes={bytes} unique_slices={} unique_bytes={unique_bytes} buffers={} memory_objects={} allocation_bytes={allocation_bytes}",
                    ctx.renderer.trace_owner(),
                    slices.len(),
                    buffers.len(),
                    allocations.len(),
                ),
            );
        }
    }
}
pub(in crate::device) use imports::accepted as imports_accepted;
mod observations;
pub(in crate::device) mod waits;

impl Device {
    /// Accept one or more native programs in one driver call. No guest opcode dispatch.
    pub fn submit(&mut self, lists: &[Program]) -> Result<Submission, Error> {
        self.submit_after(lists, None)
    }

    /// Order the first consumer by its original graphics producer receipt.
    /// Texture-lane acquisitions remain at their own consuming positions.
    pub fn submit_after(
        &mut self,
        lists: &[Program],
        producer: Option<&Submission>,
    ) -> Result<Submission, Error> {
        self.submit_after_releasing(lists, producer, &[], &[], 0)
    }

    /// Exact current raw destinations selected by an original CPU observer.
    /// Only the actually blocked prefix can schedule extra producer work.
    /// The caller publishes visibility only after this submission is accepted.
    pub(crate) fn submit_after_releasing(
        &mut self,
        lists: &[Program],
        producer: Option<&Submission>,
        interior: &[(usize, Submission)],
        raw: &[crate::PhysicalSlice],
        blocked: usize,
    ) -> Result<Submission, Error> {
        self.submit_after_releasing_with_tail_release(
            lists, producer, interior, raw, blocked, false,
        )
    }

    pub(crate) fn submit_after_releasing_with_tail_release(
        &mut self,
        lists: &[Program],
        producer: Option<&Submission>,
        interior: &[(usize, Submission)],
        raw: &[crate::PhysicalSlice],
        blocked: usize,
        tail_host_raw_released: bool,
    ) -> Result<Submission, Error> {
        if lists.is_empty() {
            return Err(Error::Invalid("empty submission"));
        }
        if blocked > raw.len() {
            return Err(Error::Invalid("blocked host release prefix"));
        }
        // Validate waits against reserved_submitted synchronously before
        // reserving a new timeline value so invalid callers fail immediately.
        let _ = waits::Waits::new_with_limit(
            &self.timeline,
            self.submitted,
            lists.len(),
            producer,
            interior,
        )?;
        self.timeline.check_alive()?;
        for p in lists {
            if !Arc::ptr_eq(&p.0.ctx, &self.ctx) {
                return Err(Error::WrongDevice);
            }
            p.0.validate(&self.maps)?;
            if !p.0.uploads_ready()? {
                return Err(Error::Invalid("issuing uninitialized native shader data"));
            }
            let _ = p.0.encoding()?;
        }
        for slice in raw {
            if !slice.has_raw_host_mapping() || !Arc::ptr_eq(&slice.span.buffer.ctx, &self.ctx) {
                return Err(Error::Invalid("invalid observed raw release"));
            }
        }
        let timestamp_spans = self.host_timestamps.destinations(lists);
        let released_timestamps = if timestamp_spans.is_empty() {
            None
        } else {
            Some(
                timestamp_spans
                    .iter()
                    .map(|span| span.buffer.address + span.offset)
                    .collect::<Arc<[_]>>(),
            )
        };
        let release_ranges = timestamp_spans.len() + raw.len();
        let needs_host_import_release =
            !tail_host_raw_released && release_ranges == 0 && writes_host_imported(lists);
        let event_addresses: Vec<u64> = lists
            .iter()
            .filter_map(Program::event_signal_address)
            .collect();
        let host_point_stride = if self.host_points_supported {
            0
        } else {
            blocked as u64
        };
        let stride = event_addresses.len() as u64 + 1 + host_point_stride;
        let reserved_tail = self.reserve_timeline(stride)?;
        let trace_accepted_ns = if self.timeline.trace_id != 0 {
            platform::frame_trace::now_ns()
        } else {
            0
        };
        let verdict_slot = Arc::new(OnceLock::new());
        let host_points_slot = Arc::new(OnceLock::new());
        let event_points = build_event_points(
            &self.timeline,
            reserved_tail,
            trace_accepted_ns,
            &verdict_slot,
            event_addresses.into_iter(),
        );
        let has_scene = lists.iter().any(Program::has_scene_ops);
        for p in lists {
            p.stamp_surface_writers(reserved_tail);
        }
        let new_images = std::mem::take(&mut self.new_images);
        let mapped_uploads = std::mem::take(&mut self.mapped_uploads);
        let deferred_graphics_wait = self.deferred_graphics_wait.take();
        let receipt = Submission {
            timeline: self.timeline.clone(),
            value: reserved_tail,
            trace_accepted_ns,
            verdict: Some(VerdictSlot::Deferred(verdict_slot.clone())),
            released_timestamps: released_timestamps.clone(),
            host_points: Some(HostPointsSlot(host_points_slot.clone())),
            event_points,
        };
        if release_ranges != 0 || tail_host_raw_released || needs_host_import_release {
            self.host_raw_cut = Some(receipt.clone());
        }
        let job = BatchJob {
            source: BatchSource::Linked {
                programs: lists.to_vec(),
                waits: interior.to_vec(),
                tail_host_raw_released,
            },
            producer: producer.cloned(),
            raw: raw.to_vec(),
            blocked,
            new_images,
            mapped_uploads,
            deferred_graphics_wait,
            released_timestamps,
            release_ranges,
            needs_host_import_release,
            reserved_tail,
            verdict_slot,
            host_points_slot,
        };
        self.submit_lane.send_batch(job)?;
        if has_scene {
            // Scene operations mutate temporal FSR frame state (`accepted_capture` /
            // `accepted_resolve`) that the caller validates immediately after flush.
            self.submit_lane.flush()?;
        }
        Ok(receipt)
    }

    /// Submit a sealed `BatchRecording` asynchronously onto `nvn-submit` so
    /// `BatchRecording::finish()` (`ordered_encoding` drain + `compile_deferred`)
    /// AND `vkQueueSubmit2` both run off `nvn-queue-progr`.
    pub fn submit_recording_after_releasing_seeded(
        &mut self,
        recording: BatchRecording,
        producer: Option<&Submission>,
        raw: &[crate::PhysicalSlice],
        blocked: usize,
        leading_seed: Option<Program>,
    ) -> Result<Submission, Error> {
        if blocked > raw.len() {
            return Err(Error::Invalid("blocked host release prefix"));
        }
        if let Some(p) = producer {
            self.validate_wait_owner(p)?;
            if p.value() > self.submitted {
                return Err(Error::Invalid("graphics wait position or producer"));
            }
        }
        for (_, wait) in recording.waits() {
            self.validate_wait_owner(wait)?;
            if wait.value() > self.submitted {
                return Err(Error::Invalid("graphics wait position or producer"));
            }
        }
        self.timeline.check_alive()?;
        for slice in raw {
            if !slice.has_raw_host_mapping() || !Arc::ptr_eq(&slice.span.buffer.ctx, &self.ctx) {
                return Err(Error::Invalid("invalid observed raw release"));
            }
        }
        if let Some(seed) = &leading_seed {
            if !Arc::ptr_eq(&seed.0.ctx, &self.ctx) {
                return Err(Error::WrongDevice);
            }
            seed.0.validate(&self.maps)?;
        }
        let meta = recording.summary(&self.host_timestamps, leading_seed.as_ref());
        if meta.empty {
            return Err(Error::Invalid("empty submission"));
        }
        let released_timestamps = if meta.released_timestamps.is_empty() {
            None
        } else {
            Some(meta.released_timestamps.into())
        };
        let release_ranges = released_timestamps
            .as_ref()
            .map_or(0, |s: &Arc<[u64]>| s.len())
            + raw.len();
        let needs_host_import_release =
            !meta.tail_host_raw_released && release_ranges == 0 && meta.writes_host_imported;
        let host_point_stride = if self.host_points_supported {
            0
        } else {
            blocked as u64
        };
        let stride = meta.event_addresses.len() as u64 + 1 + host_point_stride;
        let reserved_tail = self.reserve_timeline(stride)?;
        let trace_accepted_ns = if self.timeline.trace_id != 0 {
            platform::frame_trace::now_ns()
        } else {
            0
        };
        let verdict_slot = Arc::new(OnceLock::new());
        let host_points_slot = Arc::new(OnceLock::new());
        let event_points = build_event_points(
            &self.timeline,
            reserved_tail,
            trace_accepted_ns,
            &verdict_slot,
            meta.event_addresses.into_iter(),
        );
        for surface in &meta.write_surfaces {
            surface.0.writer.fetch_max(reserved_tail, Ordering::AcqRel);
        }
        if let Some(seed) = &leading_seed {
            seed.stamp_surface_writers(reserved_tail);
        }
        let new_images = std::mem::take(&mut self.new_images);
        let mapped_uploads = std::mem::take(&mut self.mapped_uploads);
        let deferred_graphics_wait = self.deferred_graphics_wait.take();
        let receipt = Submission {
            timeline: self.timeline.clone(),
            value: reserved_tail,
            trace_accepted_ns,
            verdict: Some(VerdictSlot::Deferred(verdict_slot.clone())),
            released_timestamps: released_timestamps.clone(),
            host_points: Some(HostPointsSlot(host_points_slot.clone())),
            event_points,
        };
        if release_ranges != 0 || meta.tail_host_raw_released || needs_host_import_release {
            self.host_raw_cut = Some(receipt.clone());
        }
        let has_scene = meta.has_scene;
        let job = BatchJob {
            source: BatchSource::Recording {
                recording,
                leading_seed,
            },
            producer: producer.cloned(),
            raw: raw.to_vec(),
            blocked,
            new_images,
            mapped_uploads,
            deferred_graphics_wait,
            released_timestamps,
            release_ranges,
            needs_host_import_release,
            reserved_tail,
            verdict_slot,
            host_points_slot,
        };
        self.submit_lane.send_batch(job)?;
        if has_scene {
            self.submit_lane.flush()?;
        }
        Ok(receipt)
    }
}

pub(crate) fn writes_host_imported_ops<'a>(
    ops: impl Iterator<Item = &'a crate::commands::Op>,
) -> bool {
    use crate::commands::Op;
    if !crate::allocation::host_import::has_live_slabs() {
        return false;
    }
    for op in ops {
        let mut found = false;
        match op {
            Op::Compare(c) => found = c.result().buffer.memory.is_host_imported(),
            Op::EventSignal(s) => found = s.destination.buffer.memory.is_host_imported(),
            Op::Timestamp(r) | Op::SampleReport(_, r) => {
                found = r.dst.buffer.memory.is_host_imported();
            }
            Op::TileTransfer(t) if !t.to_image() => {
                t.visit_raw(|span| found |= span.buffer.memory.is_host_imported());
            }
            Op::ReadBlocks(b) => found = b.target.buffer.memory.is_host_imported(),
            Op::Regions(r) if r.read => {
                r.buffer_spans(|span| found |= span.buffer.memory.is_host_imported());
            }
            Op::Copy { dst, .. } | Op::Fill { dst, .. } => {
                found = dst.buffer.memory.is_host_imported();
            }
            Op::CopyRegions(c) => {
                c.visit(|_, dst| found |= dst.buffer.memory.is_host_imported());
            }
            Op::Launch(launch) => {
                if launch.shader_storage_writes() {
                    found = true;
                } else {
                    launch.visit_buffer_uses(|u| {
                        found |= u.scope.write && u.span.buffer.memory.is_host_imported();
                    });
                }
            }
            _ => {}
        }
        if found {
            return true;
        }
    }
    false
}

fn writes_host_imported(lists: &[Program]) -> bool {
    if !crate::allocation::host_import::has_live_slabs() {
        return false;
    }
    lists.iter().any(|p| writes_host_imported_ops(p.0.ops()))
}

pub(crate) fn ensure_host_import_writes_backed(lists: &[Program]) -> Result<(), Error> {
    use crate::allocation::{Span, host_import};
    use crate::commands::Op;
    use std::ops::ControlFlow;
    if !host_import::has_unbacked_sparse_pools() {
        return Ok(());
    }
    let ensure_span = |span: &Span| -> Result<(), Error> {
        if !span.buffer.memory.owns_buffer_handle() {
            return Ok(());
        }
        host_import::ensure_buffer_backed(&span.buffer, span.offset, span.len)
    };
    for program in lists {
        for op in program.0.ops() {
            match op {
                Op::Compare(c) => ensure_span(c.result())?,
                Op::EventSignal(s) => ensure_span(&s.destination)?,
                Op::Timestamp(r) | Op::SampleReport(_, r) => ensure_span(&r.dst)?,
                Op::TileTransfer(t) if !t.to_image() => {
                    let mut err = None;
                    t.visit_raw(|span| {
                        if err.is_none() {
                            err = ensure_span(span).err();
                        }
                    });
                    if let Some(e) = err {
                        return Err(e);
                    }
                }
                Op::ReadBlocks(b) => ensure_span(&b.target)?,
                Op::Regions(r) if r.read => {
                    let mut err = None;
                    r.buffer_spans(|span| {
                        if err.is_none() {
                            err = ensure_span(span).err();
                        }
                    });
                    if let Some(e) = err {
                        return Err(e);
                    }
                }
                Op::Copy { dst, .. } | Op::Fill { dst, .. } => ensure_span(dst)?,
                Op::CopyRegions(c) => {
                    let mut err = None;
                    c.visit(|_, dst| {
                        if err.is_none() {
                            err = ensure_span(dst).err();
                        }
                    });
                    if let Some(e) = err {
                        return Err(e);
                    }
                }
                Op::Launch(launch) if launch.shader_storage_writes() => {
                    if let ControlFlow::Break(e) = launch.try_visit_buffer_uses(|u| {
                        if u.scope.write
                            && let Err(e) = ensure_span(&u.span)
                        {
                            return ControlFlow::Break(e);
                        }
                        ControlFlow::Continue(())
                    }) {
                        return Err(e);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}
