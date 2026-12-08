//! Direct primary command buffer pool, batching, sparse backing and timeline retirement.
use super::{
    barriers::DirectBarriers,
    queries::DirectQueries,
    recorder::{ActiveRenderPass, BatchRetained, DirectRecorder, DirectStats},
};
use crate::{
    Draw, Error, Preparation, RateBinding, Samples, Submission, Surface,
    allocation::host_import,
    context::Context,
    device::texture_lane::{AcquiredSeed, claim_seed},
    draw::DynamicStateCache,
    event, fault,
    predicate::{self, Gate},
    timeline::{Timeline, VerdictSlot},
    timestamp,
};
use ash::vk::{self, PipelineStageFlags2 as P};
use smallvec::SmallVec;
use std::{collections::VecDeque, sync::Arc, time::Duration};

struct Slot {
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
}

struct InFlight {
    slot: Slot,
    value: u64,
    retained: BatchRetained,
}

struct OpenBatch {
    slot: Slot,
    state: DynamicStateCache,
    resident_heap_bound: Option<usize>,
    retained: BatchRetained,
    pending_waits: Vec<(vk::Semaphore, u64, P)>,
    rp: Option<ActiveRenderPass>,
    last_rp_draw: Option<Draw>,
    active_samples: Option<Samples>,
    active_predicate: Option<Arc<Gate>>,
    stats: DirectStats,
    has_scene: bool,
    has_ops: bool,
}

pub(crate) struct DirectSubmitter {
    ctx: Arc<Context>,
    timeline: Arc<Timeline>,
    pool: vk::CommandPool,
    free_slots: Vec<Slot>,
    free_retained: Vec<BatchRetained>,
    in_flight: VecDeque<InFlight>,
    open: Option<OpenBatch>,
    barriers: DirectBarriers,
    last_rate: Option<(RateBinding, vk::Rect2D)>,
    queries: DirectQueries,
    submitted: u64,
    pub(crate) events: Arc<event::Engine>,
    pub(crate) predicates: predicate::Admission,
    pub(crate) timestamp_engine: Option<Arc<timestamp::Engine>>,
    pub(crate) clock: Option<timestamp::Clock>,
    faults: fault::Faults,
    last_verdict: Option<Arc<fault::Snapshot>>,
    pending_waits: Vec<(vk::Semaphore, u64, P)>,
}

impl DirectSubmitter {
    pub(crate) fn new(ctx: Arc<Context>, timeline: Arc<Timeline>) -> Result<Self, Error> {
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(ctx.family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }?;
        let events = Arc::new(event::Engine::new(&ctx)?);
        let barriers = DirectBarriers::new(ctx.clone());
        Ok(Self {
            ctx,
            timeline,
            pool,
            free_slots: Vec::with_capacity(8),
            free_retained: Vec::with_capacity(8),
            in_flight: VecDeque::with_capacity(16),
            open: None,
            barriers,
            last_rate: None,
            queries: DirectQueries::default(),
            submitted: 0,
            events,
            predicates: predicate::Admission::default(),
            timestamp_engine: None,
            clock: None,
            faults: fault::Faults::default(),
            last_verdict: None,
            pending_waits: Vec::new(),
        })
    }

    pub(crate) fn timeline(&self) -> &Arc<Timeline> {
        &self.timeline
    }

    pub(crate) fn submitted_value(&self) -> u64 {
        self.submitted
    }

    pub(crate) fn last_verdict(&self) -> Option<Arc<fault::Snapshot>> {
        self.last_verdict.clone()
    }

    pub(crate) fn open_draws(&self) -> u32 {
        self.open.as_ref().map_or(0, |b| b.stats.draws)
    }

    pub(crate) fn open_dispatches(&self) -> u32 {
        self.open.as_ref().map_or(0, |b| b.stats.dispatches)
    }

    pub(crate) fn in_rp(&self) -> bool {
        self.open.as_ref().is_some_and(|b| b.rp.is_some())
    }

    pub(crate) fn gpu_idle(&mut self) -> Result<bool, Error> {
        self.retire_nonblocking()?;
        Ok(self.in_flight.is_empty())
    }

    pub(crate) fn install_timestamp_clock(&mut self, clock: timestamp::Clock) {
        self.timestamp_engine = Some(clock.engine.clone());
        self.clock = Some(clock);
    }

    fn take_slot(&mut self) -> Result<Slot, Error> {
        self.retire_nonblocking()?;
        if let Some(slot) = self.free_slots.pop() {
            return Ok(slot);
        }
        let cmd = unsafe {
            self.ctx.vk.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(self.pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )
        }?[0];
        let fence = unsafe {
            self.ctx
                .vk
                .create_fence(&vk::FenceCreateInfo::default(), None)
        }?;
        Ok(Slot { cmd, fence })
    }

    fn begin_open(&mut self) -> Result<&mut OpenBatch, Error> {
        if self.open.is_none() {
            let slot = self.take_slot()?;
            unsafe {
                self.ctx.vk.begin_command_buffer(
                    slot.cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )?;
            }
            let retained = self.free_retained.pop().unwrap_or_default();
            self.open = Some(OpenBatch {
                slot,
                state: DynamicStateCache::default(),
                resident_heap_bound: None,
                retained,
                pending_waits: Vec::new(),
                rp: None,
                last_rp_draw: None,
                active_samples: None,
                active_predicate: None,
                stats: DirectStats::default(),
                has_scene: false,
                has_ops: false,
            });
        }
        Ok(self.open.as_mut().unwrap())
    }

    fn recycle_retained(&mut self, mut retained: BatchRetained) {
        retained.clear();
        if self.free_retained.len() < 16 {
            self.free_retained.push(retained);
        }
    }

    pub(crate) fn with_recorder<T>(
        &mut self,
        preparation: &Preparation,
        f: impl FnOnce(&mut DirectRecorder<'_>, &mut predicate::Admission) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.timeline.check_alive()?;
        let _ = self.begin_open()?;
        let open = self.open.as_mut().unwrap();
        let mut recorder = DirectRecorder::new(
            &self.ctx,
            preparation,
            open.slot.cmd,
            &mut self.barriers,
            &mut self.queries,
            &mut open.state,
            &mut open.resident_heap_bound,
            &mut open.retained,
            &mut open.pending_waits,
            &mut open.has_scene,
            &mut open.rp,
            &mut open.last_rp_draw,
            &mut self.last_rate,
            &mut open.active_samples,
            &mut open.active_predicate,
            &mut open.stats,
            Some(&self.events),
            self.timestamp_engine.as_ref(),
        );
        let result = f(&mut recorder, &mut self.predicates);
        open.has_ops = true;
        open.active_predicate = None;
        result
    }

    pub(crate) fn record_raw<T>(
        &mut self,
        preparation: &Preparation,
        f: impl FnOnce(&mut DirectRecorder<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.with_recorder(preparation, |r, _| f(r))
    }

    pub(crate) fn add_wait(&mut self, semaphore: vk::Semaphore, value: u64, stages: P) {
        if let Some(existing) = self
            .pending_waits
            .iter_mut()
            .find(|(s, _, _)| *s == semaphore)
        {
            existing.1 = existing.1.max(value);
            existing.2 |= stages;
        } else {
            self.pending_waits.push((semaphore, value, stages));
        }
    }

    pub(crate) fn acquire_seed(
        &mut self,
        preparation: &Preparation,
        surface: &Surface,
    ) -> Result<(), Error> {
        if surface.pending_seed().is_none() {
            return Ok(());
        }
        self.record_raw(preparation, |r| {
            r.acquire_seed(surface);
            Ok(())
        })
    }

    pub(crate) fn flush(&mut self, preparation: &Preparation) -> Result<Option<Submission>, Error> {
        let Some(mut batch) = self.open.take() else {
            if self.pending_waits.is_empty() {
                return Ok(None);
            }
            return self.submit_empty_wait().map(Some);
        };
        if !batch.has_ops && batch.pending_waits.is_empty() && self.pending_waits.is_empty() {
            unsafe {
                let _ = self.ctx.vk.end_command_buffer(batch.slot.cmd);
                let _ = self
                    .ctx
                    .vk
                    .reset_command_buffer(batch.slot.cmd, vk::CommandBufferResetFlags::empty());
            }
            self.barriers.reset();
            self.recycle_retained(batch.retained);
            self.free_slots.push(batch.slot);
            return Ok(None);
        }

        // Back sparse buffers and synchronize host-imported pools BEFORE submit.
        if let Err(err) = self.barriers.ensure_sparse_backed_and_sync() {
            let _ = unsafe { self.ctx.vk.end_command_buffer(batch.slot.cmd) };
            let _ = unsafe {
                self.ctx
                    .vk
                    .reset_command_buffer(batch.slot.cmd, vk::CommandBufferResetFlags::empty())
            };
            self.barriers.reset();
            self.recycle_retained(batch.retained);
            self.free_slots.push(batch.slot);
            return Err(err);
        }

        // Drain any remaining un-claimed direct seeds if batch wasn't empty.
        let leftover_seeds = self.ctx.take_direct_seeds();
        for s in leftover_seeds {
            if let Some(acquired) = claim_seed(&s, preparation.0.seeds.family()) {
                match acquired {
                    AcquiredSeed::Initial(initial, s) => {
                        initial.record(&s, batch.slot.cmd);
                        batch.retained.initials.push(initial);
                        batch.retained.write_surfaces.push(s.clone());
                        batch.retained.surfaces.push(s);
                    }
                    AcquiredSeed::Transfer {
                        wait_value,
                        image_barrier,
                        encoded_barrier,
                        surface: s,
                    } => {
                        let encoded = encoded_barrier.into_iter().collect::<SmallVec<[_; 1]>>();
                        let imgs = [image_barrier];
                        unsafe {
                            self.ctx.vk.cmd_pipeline_barrier2(
                                batch.slot.cmd,
                                &vk::DependencyInfo::default()
                                    .image_memory_barriers(&imgs)
                                    .buffer_memory_barriers(&encoded),
                            );
                        }
                        batch.pending_waits.push((
                            preparation.0.seeds.timeline_semaphore(),
                            wait_value,
                            P::ALL_COMMANDS,
                        ));
                        batch.retained.write_surfaces.push(s.clone());
                        batch.retained.surfaces.push(s);
                    }
                }
            }
        }

        if let Some(rp) = batch.rp.take() {
            self.queries.close_active(batch.slot.cmd);
            unsafe { self.ctx.vk.cmd_end_rendering(batch.slot.cmd) };
            self.barriers.release_rp_writes(&rp.written);
        }
        self.queries.close_active(batch.slot.cmd);
        let _ = self
            .queries
            .flush_pending(&self.ctx, batch.slot.cmd, &mut self.barriers)?;
        self.queries.finish_active_slab();
        batch
            .retained
            .queries
            .append(&mut self.queries.consumed_queries);
        batch
            .retained
            .timestamp_batches
            .append(&mut self.queries.timestamp_batches);
        batch
            .retained
            .buffers
            .append(&mut self.queries.report_tables);
        let has_timestamps = self.queries.has_timestamps();
        self.queries.reset_batch();

        if self.barriers.flush_all_pending_order(batch.slot.cmd, false) {
            batch.stats.nvn_barriers_emitted += 1;
        }
        self.barriers.flush_transfer_writes(batch.slot.cmd);
        if self.barriers.flush_sampled_writes(batch.slot.cmd, false) {
            batch.stats.sampled_flushes_emitted += 1;
        }
        self.barriers.finish_batch(batch.slot.cmd);
        self.barriers.reset();
        unsafe { self.ctx.vk.end_command_buffer(batch.slot.cmd) }?;
        if platform::frame_trace::active() {
            let s = batch.stats;
            platform::frame_trace::event(
                "nvn_direct_batch",
                format_args!(
                    "draws={} dispatches={} rps_opened={} end_rp_target={} end_rp_store={} end_rp_buf_barrier={} end_rp_sampled_flush={} end_rp_transfer_flush={} end_rp_compare={} end_rp_upload={} end_rp_patch={} end_rp_query_flush={} end_rp_barrier={} end_rp_alias={} end_rp_other={} compare_batches={} compare_items={} rate_converts={} rate_reopens={} query_flushes={} alias_copies={} alias_tiled={} nvn_barriers={} sampled_flushes={} sample_skip={} sample_precise={}",
                    s.draws,
                    s.dispatches,
                    s.rps_opened,
                    s.end_rp_target,
                    s.end_rp_store,
                    s.end_rp_buf_barrier,
                    s.end_rp_sampled_flush,
                    s.end_rp_transfer_flush,
                    s.end_rp_compare,
                    s.end_rp_upload,
                    s.end_rp_patch,
                    s.end_rp_query_flush,
                    s.end_rp_barrier,
                    s.end_rp_alias,
                    s.end_rp_other,
                    s.compare_batches,
                    s.compare_items,
                    s.rate_converts,
                    s.rate_reopens,
                    s.query_flushes,
                    s.alias_copies,
                    s.alias_tiled,
                    s.nvn_barriers_emitted,
                    s.sampled_flushes_emitted,
                    s.sample_skip,
                    s.sample_precise,
                ),
            );
        }

        // Prepare calibrated timestamp slot if timestamps are recorded in this batch.
        let mut clock_slot = if has_timestamps {
            self.clock
                .as_mut()
                .map(timestamp::Clock::prepare)
                .transpose()?
        } else {
            None
        };

        // Fault snapshot at batch boundary.
        let fault_prepared = self.faults.prepare(&preparation.0.fault, Vec::new())?;
        let fault_cmd = fault_prepared.command();

        let next_value = self
            .submitted
            .checked_add(1)
            .ok_or(Error::Invalid("timeline exhausted"))?;

        let mut waits: SmallVec<[vk::SemaphoreSubmitInfo<'static>; 4]> = SmallVec::new();
        for (sem, val, mask) in self
            .pending_waits
            .drain(..)
            .chain(batch.pending_waits.drain(..))
        {
            waits.push(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(sem)
                    .value(val)
                    .stage_mask(mask),
            );
        }

        let mut cmd_infos: SmallVec<[vk::CommandBufferSubmitInfo<'static>; 3]> = SmallVec::new();
        if let Some(slot) = &clock_slot {
            cmd_infos.push(vk::CommandBufferSubmitInfo::default().command_buffer(slot.command));
        }
        cmd_infos.push(vk::CommandBufferSubmitInfo::default().command_buffer(batch.slot.cmd));
        if fault_cmd != vk::CommandBuffer::null() {
            cmd_infos.push(vk::CommandBufferSubmitInfo::default().command_buffer(fault_cmd));
        }

        let signal_infos = [vk::SemaphoreSubmitInfo::default()
            .semaphore(self.timeline.semaphore)
            .value(next_value)
            .stage_mask(P::ALL_COMMANDS)];

        let submit_info = [vk::SubmitInfo2::default()
            .wait_semaphore_infos(&waits)
            .command_buffer_infos(&cmd_infos)
            .signal_semaphore_infos(&signal_infos)];

        let submit_res = unsafe {
            self.ctx
                .renderer
                .submit(&submit_info, batch.slot.fence, next_value)
        };
        if let Err(vk_err) = submit_res {
            let lost = matches!(vk_err, vk::Result::ERROR_DEVICE_LOST);
            if let Some(slot) = clock_slot.take()
                && let Some(clock) = &mut self.clock
            {
                clock.cancel(slot, lost);
            }
            self.faults.cancel(fault_prepared, lost);
            let err = Error::Vulkan(vk_err);
            self.timeline.record_submit_error(err.clone());
            return Err(err);
        }

        self.submitted = next_value;
        if let Some(slot) = clock_slot.take()
            && let Some(clock) = &mut self.clock
        {
            clock.accept(next_value, slot);
        }
        let snapshot = fault_prepared.into_snapshot(next_value);
        self.faults.accept_snapshot(snapshot.clone());
        self.last_verdict = Some(snapshot.clone());

        let trace_accepted_ns = if self.timeline.trace_id != 0 {
            platform::frame_trace::now_ns()
        } else {
            0
        };
        let receipt = Submission {
            timeline: self.timeline.clone(),
            value: next_value,
            trace_accepted_ns,
            verdict: Some(VerdictSlot::Ready(snapshot)),
        };
        for surface in &batch.retained.write_surfaces {
            surface
                .0
                .writer
                .fetch_max(next_value, std::sync::atomic::Ordering::AcqRel);
        }
        for scene_op in &batch.retained.scene_ops {
            scene_op.accepted(&receipt);
        }
        self.in_flight.push_back(InFlight {
            slot: batch.slot,
            value: next_value,
            retained: batch.retained,
        });
        self.ctx
            .work
            .submitted
            .store(next_value, std::sync::atomic::Ordering::Release);
        let _ = host_import::has_live_slabs();
        Ok(Some(receipt))
    }

    pub(crate) fn submit_empty_wait(&mut self) -> Result<Submission, Error> {
        self.timeline.check_alive()?;
        let slot = self.take_slot()?;
        let next_value = self
            .submitted
            .checked_add(1)
            .ok_or(Error::Invalid("timeline exhausted"))?;
        let waits: SmallVec<[vk::SemaphoreSubmitInfo<'static>; 4]> = self
            .pending_waits
            .drain(..)
            .map(|(sem, val, mask)| {
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(sem)
                    .value(val)
                    .stage_mask(mask)
            })
            .collect();
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(self.timeline.semaphore)
            .value(next_value)
            .stage_mask(P::ALL_COMMANDS)];
        let infos = [vk::SubmitInfo2::default()
            .wait_semaphore_infos(&waits)
            .signal_semaphore_infos(&signals)];
        unsafe {
            self.ctx
                .renderer
                .submit(&infos, slot.fence, next_value)
                .map_err(|e| {
                    let err = Error::Vulkan(e);
                    self.timeline.record_submit_error(err.clone());
                    err
                })?;
        }
        self.submitted = next_value;
        self.in_flight.push_back(InFlight {
            slot,
            value: next_value,
            retained: BatchRetained::default(),
        });
        let trace_accepted_ns = if self.timeline.trace_id != 0 {
            platform::frame_trace::now_ns()
        } else {
            0
        };
        Ok(Submission {
            timeline: self.timeline.clone(),
            value: next_value,
            trace_accepted_ns,
            verdict: self
                .last_verdict
                .as_ref()
                .map(|s| VerdictSlot::Ready(s.clone())),
        })
    }

    pub(crate) fn retire_nonblocking(&mut self) -> Result<u64, Error> {
        let mut completed = self.timeline.observed();
        while let Some(front) = self.in_flight.front() {
            let done = unsafe { self.ctx.vk.get_fence_status(front.slot.fence) }?;
            if !done {
                break;
            }
            let finished = self.in_flight.pop_front().unwrap();
            completed = completed.max(finished.value);
            unsafe {
                self.ctx.vk.reset_fences(&[finished.slot.fence])?;
                // Strictly reset primary CB BEFORE dropping batch_retained!
                self.ctx.vk.reset_command_buffer(
                    finished.slot.cmd,
                    vk::CommandBufferResetFlags::empty(),
                )?;
            }
            self.recycle_retained(finished.retained);
            self.free_slots.push(finished.slot);
        }
        if completed > self.timeline.observed() {
            self.timeline.remember(completed);
        }
        let _ = self.faults.retire(completed)?;
        if let Some(clock) = &mut self.clock {
            clock.retire(completed);
        }
        Ok(completed)
    }

    pub(crate) fn wait_submission(&mut self, value: u64, ns: u64) -> Result<bool, Error> {
        if value <= self.retire_nonblocking()? {
            return Ok(true);
        }
        let sem = [self.timeline.semaphore];
        let vals = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&sem)
            .values(&vals);
        if ns == u64::MAX {
            let slice_ns = Duration::from_millis(50).as_nanos() as u64;
            while self.timeline.completed()? < value {
                self.timeline.check_alive_fast()?;
                match unsafe { self.ctx.vk.wait_semaphores(&info, slice_ns) } {
                    Ok(()) => break,
                    Err(vk::Result::TIMEOUT) => {}
                    Err(e) => return self.timeline.track(Err(e.into())),
                }
                let _ = self.retire_nonblocking()?;
            }
            let _ = self.retire_nonblocking()?;
            return Ok(true);
        }
        match unsafe { self.ctx.vk.wait_semaphores(&info, ns) } {
            Ok(()) => {
                let _ = self.retire_nonblocking()?;
                Ok(true)
            }
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(e) => self.timeline.track(Err(e.into())),
        }
    }

    pub(crate) fn wait_idle(&mut self, preparation: &Preparation) -> Result<(), Error> {
        if let Some(sub) = self.flush(preparation)? {
            let _ = self.wait_submission(sub.value(), u64::MAX)?;
        } else if self.submitted > 0 {
            let _ = self.wait_submission(self.submitted, u64::MAX)?;
        }
        Ok(())
    }
}

impl Drop for DirectSubmitter {
    fn drop(&mut self) {
        if let Some(mut open) = self.open.take() {
            self.queries.close_active(open.slot.cmd);
            if open.rp.take().is_some() {
                unsafe { self.ctx.vk.cmd_end_rendering(open.slot.cmd) };
            }
            self.queries.reset_batch();
            unsafe {
                let _ = self.ctx.vk.end_command_buffer(open.slot.cmd);
                let _ = self
                    .ctx
                    .vk
                    .reset_command_buffer(open.slot.cmd, vk::CommandBufferResetFlags::empty());
                self.ctx.vk.destroy_fence(open.slot.fence, None);
            }
            open.retained.clear();
        }
        while let Some(mut cut) = self.in_flight.pop_front() {
            unsafe {
                let _ = self
                    .ctx
                    .vk
                    .wait_for_fences(&[cut.slot.fence], true, u64::MAX);
                let _ = self
                    .ctx
                    .vk
                    .reset_command_buffer(cut.slot.cmd, vk::CommandBufferResetFlags::empty());
                self.ctx.vk.destroy_fence(cut.slot.fence, None);
            }
            cut.retained.clear();
        }
        for slot in self.free_slots.drain(..) {
            unsafe { self.ctx.vk.destroy_fence(slot.fence, None) };
        }
        unsafe { self.ctx.vk.destroy_command_pool(self.pool, None) };
    }
}
