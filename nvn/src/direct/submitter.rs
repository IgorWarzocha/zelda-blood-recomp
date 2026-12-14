//! Direct primary command buffer pool, batching, sparse backing and timeline retirement.
use super::{
    barriers::DirectBarriers,
    queries::DirectQueries,
    recorder::{ActiveRenderPass, BatchRetained, DirectRecorder, DirectStats, PendingClear},
};
use crate::{
    Error, Preparation, RateBinding, Samples, Submission, Surface,
    context::Context,
    device::texture_lane::{AcquiredSeed, claim_seed},
    draw::{DynamicStateCache, RenderTargets},
    event, fault,
    predicate::Gate,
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
    trace_query: Option<u32>,
}

/// Opt-in per-batch GPU envelopes while a frame-causal capture is active.
const TRACE_QUERIES: u32 = 1024;
struct GpuTrace {
    pool: vk::QueryPool,
    next: u32,
    free: Vec<u32>,
    period: f64,
    bits: u32,
}

struct OpenBatch {
    slot: Slot,
    state: DynamicStateCache,
    resident_heap_bound: Option<usize>,
    retained: BatchRetained,
    pending_waits: Vec<(vk::Semaphore, u64, P)>,
    rp: Option<ActiveRenderPass>,
    last_targets: Option<RenderTargets>,
    active_samples: Option<Samples>,
    active_predicate: Option<Arc<Gate>>,
    pending_clears: SmallVec<[PendingClear; 4]>,
    stats: DirectStats,
    has_scene: bool,
    has_ops: bool,
    trace_query: Option<u32>,
    opened_ns: u64,
}

pub(crate) struct DirectSubmitter {
    ctx: Arc<Context>,
    timeline: Arc<Timeline>,
    pool: vk::CommandPool,
    free_slots: Vec<Slot>,
    free_retained: Vec<BatchRetained>,
    in_flight: VecDeque<InFlight>,
    // Earlier direct-heap readers may still be executing if recording or
    // submit fails. Only transfer these owners to an accepted fence.
    retiring_images: Vec<crate::surface::Image>,
    open: Option<OpenBatch>,
    barriers: DirectBarriers,
    last_rate: Option<(RateBinding, vk::Rect2D)>,
    queries: DirectQueries,
    submitted: u64,
    pub(crate) events: Arc<event::Engine>,
    pub(crate) timestamp_engine: Option<Arc<timestamp::Engine>>,
    pub(crate) clock: Option<timestamp::Clock>,
    faults: fault::Faults,
    failed_retained: Option<Box<BatchRetained>>,
    last_verdict: Option<Arc<fault::Snapshot>>,
    pending_waits: Vec<(vk::Semaphore, u64, P)>,
    last_sparse_bind_waited: u64,
    gpu_trace: Option<GpuTrace>,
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
            retiring_images: Vec::new(),
            open: None,
            barriers,
            last_rate: None,
            queries: DirectQueries::default(),
            submitted: 0,
            events,
            timestamp_engine: None,
            clock: None,
            faults: fault::Faults::default(),
            failed_retained: None,
            last_verdict: None,
            pending_waits: Vec::new(),
            last_sparse_bind_waited: 0,
            gpu_trace: None,
        })
    }

    pub(crate) fn last_verdict(&self) -> Option<Arc<fault::Snapshot>> {
        self.last_verdict.clone()
    }

    pub(crate) fn submitted(&self) -> u64 {
        self.submitted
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

    fn trace_begin(&mut self, cmd: vk::CommandBuffer) -> Option<u32> {
        if !platform::frame_trace::active() {
            return None;
        }
        if self.gpu_trace.is_none() {
            let support = self.ctx.timestamps.as_ref();
            let pool = support
                .and_then(|_| unsafe {
                    self.ctx
                        .vk
                        .create_query_pool(
                            &vk::QueryPoolCreateInfo::default()
                                .query_type(vk::QueryType::TIMESTAMP)
                                .query_count(TRACE_QUERIES),
                            None,
                        )
                        .ok()
                })
                .unwrap_or_default();
            if pool == vk::QueryPool::null() {
                platform::frame_trace::event(
                    "missing_edge",
                    format_args!("kind=nvn_batch_gpu timestamps={}", support.is_some()),
                );
            }
            self.ctx.renderer.trace_clock();
            self.gpu_trace = Some(GpuTrace {
                pool,
                next: 0,
                free: Vec::new(),
                period: support.map_or(0.0, |s| s.period),
                bits: support.map_or(0, |s| s.mask.count_ones()),
            });
        }
        let trace = self.gpu_trace.as_mut()?;
        if trace.pool == vk::QueryPool::null() {
            return None;
        }
        let first = trace.free.pop().or_else(|| {
            (trace.next + 2 <= TRACE_QUERIES).then(|| {
                trace.next += 2;
                trace.next - 2
            })
        })?;
        if !platform::frame_trace::gpu_pending() {
            trace.free.push(first);
            return None;
        }
        unsafe {
            self.ctx.vk.cmd_reset_query_pool(cmd, trace.pool, first, 2);
            self.ctx
                .vk
                .cmd_write_timestamp2(cmd, P::TOP_OF_PIPE, trace.pool, first);
        }
        Some(first)
    }

    fn trace_retire(&mut self, value: u64, query: u32) {
        let Some(trace) = self.gpu_trace.as_mut() else {
            return;
        };
        let mut ticks = [0u64; 2];
        let result = unsafe {
            self.ctx.vk.get_query_pool_results(
                trace.pool,
                query,
                &mut ticks,
                vk::QueryResultFlags::TYPE_64,
            )
        };
        platform::frame_trace::gpu_done(format_args!(
            "owner={} generation={value} label=nvn_batch query={query} ticks_begin={} ticks_end={} period_ns={} valid_bits={} result={result:?}",
            self.ctx.renderer.trace_owner(),
            ticks[0],
            ticks[1],
            trace.period,
            trace.bits
        ));
        if result.is_ok() {
            trace.free.push(query);
        }
    }

    /// A traced batch that never reached the queue still owes its pending result.
    fn trace_abandon(&mut self, query: Option<u32>) {
        let (Some(query), Some(trace)) = (query, self.gpu_trace.as_mut()) else {
            return;
        };
        trace.free.push(query);
        platform::frame_trace::gpu_done(format_args!(
            "owner={} label=nvn_batch query={query} result=abandoned",
            self.ctx.renderer.trace_owner()
        ));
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
            let trace_query = self.trace_begin(slot.cmd);
            let opened_ns = if trace_query.is_some() {
                platform::frame_trace::now_ns()
            } else {
                0
            };
            self.open = Some(OpenBatch {
                slot,
                state: DynamicStateCache::default(),
                resident_heap_bound: None,
                retained,
                pending_waits: Vec::new(),
                rp: None,
                last_targets: None,
                active_samples: None,
                active_predicate: None,
                pending_clears: SmallVec::new(),
                stats: DirectStats::default(),
                has_scene: false,
                has_ops: false,
                trace_query,
                opened_ns,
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

    pub(crate) fn record_raw<T>(
        &mut self,
        preparation: &Preparation,
        f: impl FnOnce(&mut DirectRecorder<'_>) -> Result<T, Error>,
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
            &mut self.retiring_images,
            &mut open.pending_waits,
            &mut open.has_scene,
            &mut open.rp,
            &mut open.last_targets,
            &mut self.last_rate,
            &mut open.active_samples,
            &mut open.active_predicate,
            &mut open.pending_clears,
            &mut open.stats,
            Some(&self.events),
            self.timestamp_engine.as_ref(),
        );
        let result = f(&mut recorder);
        open.has_ops = true;
        open.active_predicate = None;
        result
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
            self.trace_abandon(batch.trace_query);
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
            self.trace_abandon(batch.trace_query);
            return Err(err);
        }

        // Preparation can publish a seed after the final draw. Its transfer
        // or ownership barrier needs to be outside dynamic rendering.
        let end_rp_submit = batch.rp.is_some();
        if let Some(rp) = batch.rp.take() {
            self.queries.close_active(batch.slot.cmd);
            unsafe { self.ctx.vk.cmd_end_rendering(batch.slot.cmd) };
            self.barriers.release_rp_writes(&rp.written);
        }
        if !batch.pending_clears.is_empty() {
            let mut recorder = DirectRecorder::new(
                &self.ctx,
                preparation,
                batch.slot.cmd,
                &mut self.barriers,
                &mut self.queries,
                &mut batch.state,
                &mut batch.resident_heap_bound,
                &mut batch.retained,
                &mut self.retiring_images,
                &mut batch.pending_waits,
                &mut batch.has_scene,
                &mut batch.rp,
                &mut batch.last_targets,
                &mut self.last_rate,
                &mut batch.active_samples,
                &mut batch.active_predicate,
                &mut batch.pending_clears,
                &mut batch.stats,
                Some(&self.events),
                self.timestamp_engine.as_ref(),
            );
            recorder.flush_pending_clears();
        }
        self.queries.close_active(batch.slot.cmd);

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

        let _ = self
            .queries
            .flush_pending(&self.ctx, batch.slot.cmd, &mut self.barriers)?;
        let epoch = self.queries.finish_batch(&mut batch.retained);

        if self.barriers.flush_all_pending_order(batch.slot.cmd, false) {
            batch.stats.nvn_barriers_emitted += 1;
        }
        self.barriers.flush_transfer_writes(batch.slot.cmd);
        if self.barriers.flush_sampled_writes(batch.slot.cmd, false) {
            batch.stats.sampled_flushes_emitted += 1;
        }
        self.barriers.finish_batch(batch.slot.cmd);
        self.barriers.reset();
        if let (Some(query), Some(trace)) = (batch.trace_query, &self.gpu_trace) {
            unsafe {
                self.ctx.vk.cmd_write_timestamp2(
                    batch.slot.cmd,
                    P::BOTTOM_OF_PIPE,
                    trace.pool,
                    query + 1,
                );
            }
        }
        unsafe { self.ctx.vk.end_command_buffer(batch.slot.cmd) }?;
        if platform::frame_trace::active() {
            let s = batch.stats;
            platform::frame_trace::event(
                "nvn_direct_batch",
                format_args!(
                    "batch={} opened_ns={} draws={} dispatches={} rps_opened={} end_rp_target={} end_rp_store={} end_rp_buf_barrier={} end_rp_sampled_flush={} end_rp_transfer_flush={} end_rp_compare={} end_rp_upload={} end_rp_patch={} end_rp_query_flush={} end_rp_barrier={} end_rp_alias={} end_rp_seed={} end_rp_storage={} end_rp_dispatch={} end_rp_clear_texture={} end_rp_clear_attachment={} end_rp_clear_masked={} end_rp_copy_buffer={} end_rp_clear_buffer={} end_rp_copy_texture={} end_rp_upload_texture={} end_rp_event={} end_rp_scene={} end_rp_readback={} end_rp_submit={} compare_batches={} compare_items={} rate_converts={} rate_reopens={} query_flushes={} alias_copies={} alias_tiled={} nvn_barriers={} sampled_flushes={} sample_skip={} sample_precise={} clears_folded={} query_pages={}",
                    self.submitted + 1,
                    batch.opened_ns,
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
                    s.end_rp_seed,
                    s.end_rp_storage,
                    s.end_rp_dispatch,
                    s.end_rp_clear_texture,
                    s.end_rp_clear_attachment,
                    s.end_rp_clear_masked,
                    s.end_rp_copy_buffer,
                    s.end_rp_clear_buffer,
                    s.end_rp_copy_texture,
                    s.end_rp_upload_texture,
                    s.end_rp_event,
                    s.end_rp_scene,
                    s.end_rp_readback,
                    u32::from(end_rp_submit),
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
                    s.clears_folded,
                    batch.retained.query_pages.len(),
                ),
            );
        }

        if let Some(epoch) = epoch {
            self.clock
                .as_ref()
                .ok_or(Error::Invalid(
                    "timestamp report without an installed clock",
                ))?
                .install(&epoch)?;
            batch.retained.buffers.push(epoch.buffer);
        }

        // Fault snapshot at batch boundary.
        let fault_prepared = self.faults.prepare(&preparation.0.fault)?;

        let next_value = self
            .submitted
            .checked_add(1)
            .ok_or(Error::Invalid("timeline exhausted"))?;

        let mut waits: SmallVec<[vk::SemaphoreSubmitInfo<'static>; 4]> = SmallVec::new();
        let sparse_wait = self
            .ctx
            .sparse_bind
            .latest()
            .filter(|&(_, val)| val > self.last_sparse_bind_waited);
        if let Some((sem, val)) = sparse_wait {
            waits.push(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(sem)
                    .value(val)
                    .stage_mask(P::ALL_COMMANDS),
            );
        }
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

        let mut cmd_infos: SmallVec<[vk::CommandBufferSubmitInfo<'static>; 2]> = SmallVec::new();
        cmd_infos.push(vk::CommandBufferSubmitInfo::default().command_buffer(batch.slot.cmd));
        if let Some(fault_cmd) = fault_prepared.copy_command() {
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

        let submit_begin = batch.trace_query.map(|_| platform::frame_trace::now_ns());
        let submit_res = unsafe {
            self.ctx
                .renderer
                .submit(&submit_info, batch.slot.fence, next_value)
        };
        if let Some(begin_ns) = submit_begin {
            let end_ns = platform::frame_trace::now_ns();
            platform::frame_trace::event(
                "nvn_direct_submit",
                format_args!(
                    "batch={next_value} begin_ns={begin_ns} end_ns={end_ns} accepted={}",
                    submit_res.is_ok()
                ),
            );
        }
        if let Err(vk_err) = submit_res {
            let lost = matches!(vk_err, vk::Result::ERROR_DEVICE_LOST);
            if lost {
                // A lost submission is not proof that its reads never began.
                self.failed_retained = Some(Box::new(batch.retained));
            }
            self.faults.cancel(fault_prepared, lost);
            self.trace_abandon(batch.trace_query);
            let err = Error::Vulkan(vk_err);
            self.timeline.record_submit_error(err.clone());
            return Err(err);
        }

        self.submitted = next_value;
        if let Some((_, val)) = sparse_wait {
            self.last_sparse_bind_waited = val;
        }
        let snapshot = fault_prepared.into_snapshot(next_value);
        self.faults.accept_snapshot(snapshot.clone());
        self.last_verdict = Some(snapshot.clone());

        let receipt = Submission {
            timeline: self.timeline.clone(),
            value: next_value,
            verdict: Some(VerdictSlot::Ready(snapshot)),
        };
        for surface in &batch.retained.write_surfaces {
            surface
                .0
                .writer
                .fetch_max(next_value, std::sync::atomic::Ordering::AcqRel);
        }
        for surface in &batch.retained.cleared_surfaces {
            surface
                .0
                .clear_writer
                .store(next_value, std::sync::atomic::Ordering::Release);
        }
        for scene_op in &batch.retained.scene_ops {
            scene_op.accepted(&receipt);
        }
        if !self.retiring_images.is_empty() {
            std::mem::swap(
                &mut batch.retained.retired_images,
                &mut self.retiring_images,
            );
        }
        self.in_flight.push_back(InFlight {
            slot: batch.slot,
            value: next_value,
            retained: batch.retained,
            trace_query: batch.trace_query,
        });
        self.ctx
            .work
            .submitted
            .store(next_value, std::sync::atomic::Ordering::Release);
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
            trace_query: None,
        });
        Ok(Submission {
            timeline: self.timeline.clone(),
            value: next_value,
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
            if let Some(query) = finished.trace_query {
                self.trace_retire(finished.value, query);
            }
        }
        if completed > self.timeline.observed() {
            self.timeline.remember(completed);
        }
        let _ = self.faults.retire(completed)?;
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
        if let Some(trace) = self.gpu_trace.take()
            && trace.pool != vk::QueryPool::null()
        {
            unsafe { self.ctx.vk.destroy_query_pool(trace.pool, None) };
        }
        unsafe { self.ctx.vk.destroy_command_pool(self.pool, None) };
    }
}
