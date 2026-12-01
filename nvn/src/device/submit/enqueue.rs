//! Graphics queue acceptance and independent event completion points.
use super::{
    event_points::Cuts,
    waits::{queue, queue_points},
    *,
};

const GPU_TIMING_RING_SLOTS: u32 = 64;
const GPU_TIMING_GROW_CHUNK: u32 = 16;

struct PendingBatchTiming {
    value: u64,
    slot: u32,
    body_cbs: usize,
    submitted_ns: u64,
    timeline_id: u64,
}

struct PreparedBatchTiming {
    slot: u32,
    begin_cmd: vk::CommandBuffer,
    end_cmd: vk::CommandBuffer,
}

struct BatchTimingRing {
    renderer: native_vk::graphics::RetainedDevice,
    pool: vk::QueryPool,
    cmd_pool: vk::CommandPool,
    begin_cmds: Vec<vk::CommandBuffer>,
    end_cmds: Vec<vk::CommandBuffer>,
    allocated: u32,
    free: Vec<u32>,
    pending: VecDeque<PendingBatchTiming>,
    mask: u64,
    period: f64,
    origin_tick: Option<u64>,
}

impl Drop for BatchTimingRing {
    fn drop(&mut self) {
        let vk = self.renderer.device();
        unsafe {
            vk.destroy_command_pool(self.cmd_pool, None);
            vk.destroy_query_pool(self.pool, None);
        }
    }
}

impl BatchTimingRing {
    fn new(ctx: &Context) -> Result<Option<Self>, Error> {
        let bits = ctx.caps.timestamp_bits;
        let period = f64::from(ctx.caps.limits.timestamp_period);
        if !(1..=64).contains(&bits)
            || !period.is_finite()
            || period <= 0.0
            || !crate::timestamp::host_query_reset(ctx)
        {
            return Ok(None);
        }
        let total_queries = GPU_TIMING_RING_SLOTS * 2;
        let pool = unsafe {
            ctx.vk.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(total_queries),
                None,
            )
        }?;
        unsafe { ctx.vk.reset_query_pool(pool, 0, total_queries) };
        let cmd_pool = match unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        } {
            Ok(p) => p,
            Err(e) => {
                unsafe { ctx.vk.destroy_query_pool(pool, None) };
                return Err(e.into());
            }
        };
        let mut ring = Self {
            renderer: ctx.renderer.clone(),
            pool,
            cmd_pool,
            begin_cmds: Vec::with_capacity(GPU_TIMING_RING_SLOTS as usize),
            end_cmds: Vec::with_capacity(GPU_TIMING_RING_SLOTS as usize),
            allocated: 0,
            free: Vec::with_capacity(GPU_TIMING_RING_SLOTS as usize),
            pending: VecDeque::new(),
            mask: u64::MAX >> (64 - bits),
            period,
            origin_tick: None,
        };
        ring.grow(ctx)?;
        Ok(Some(ring))
    }

    fn grow(&mut self, ctx: &Context) -> Result<(), Error> {
        let start = self.allocated;
        let count = GPU_TIMING_GROW_CHUNK.min(GPU_TIMING_RING_SLOTS - start);
        if count == 0 {
            return Ok(());
        }
        let cmds = unsafe {
            ctx.vk.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(self.cmd_pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(count * 2),
            )
        }?;
        let mut begin = Vec::with_capacity(count as usize);
        let mut end = Vec::with_capacity(count as usize);
        let record = (|| -> Result<(), Error> {
            for offset in 0..count {
                let slot = start + offset;
                let begin_cmd = cmds[(offset * 2) as usize];
                let end_cmd = cmds[(offset * 2 + 1) as usize];
                unsafe {
                    ctx.vk
                        .begin_command_buffer(begin_cmd, &vk::CommandBufferBeginInfo::default())?;
                    ctx.vk.cmd_write_timestamp2(
                        begin_cmd,
                        vk::PipelineStageFlags2::TOP_OF_PIPE,
                        self.pool,
                        slot * 2,
                    );
                    ctx.vk.end_command_buffer(begin_cmd)?;

                    ctx.vk
                        .begin_command_buffer(end_cmd, &vk::CommandBufferBeginInfo::default())?;
                    ctx.vk.cmd_write_timestamp2(
                        end_cmd,
                        vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
                        self.pool,
                        slot * 2 + 1,
                    );
                    ctx.vk.end_command_buffer(end_cmd)?;
                }
                begin.push(begin_cmd);
                end.push(end_cmd);
            }
            Ok(())
        })();
        if let Err(error) = record {
            unsafe { ctx.vk.free_command_buffers(self.cmd_pool, &cmds) };
            return Err(error);
        }
        self.begin_cmds.extend(begin);
        self.end_cmds.extend(end);
        self.free.extend((start..start + count).rev());
        self.allocated = start + count;
        Ok(())
    }
}

/// Host-reset GPU timestamp ring bracketing each Vulkan batch while
/// `platform::frame_trace::active()` is true. Zero overhead when inactive.
#[derive(Default)]
pub(in crate::device) struct BatchTimestamps {
    ring: Option<BatchTimingRing>,
    disabled: bool,
}

impl BatchTimestamps {
    fn needs_retire(&self) -> bool {
        self.ring
            .as_ref()
            .is_some_and(|ring| ring.free.len() <= 4 && !ring.pending.is_empty())
    }

    fn prepare(&mut self, ctx: &Context) -> Result<Option<PreparedBatchTiming>, Error> {
        if self.disabled {
            return Ok(None);
        }
        if self.ring.is_none() {
            match BatchTimingRing::new(ctx)? {
                Some(ring) => self.ring = Some(ring),
                None => {
                    self.disabled = true;
                    return Ok(None);
                }
            }
        }
        let ring = self.ring.as_mut().unwrap();
        if ring.free.is_empty() && ring.allocated < GPU_TIMING_RING_SLOTS {
            ring.grow(ctx)?;
        }
        let Some(slot) = ring.free.pop() else {
            return Ok(None);
        };
        Ok(Some(PreparedBatchTiming {
            slot,
            begin_cmd: ring.begin_cmds[slot as usize],
            end_cmd: ring.end_cmds[slot as usize],
        }))
    }

    fn cancel(&mut self, prepared: PreparedBatchTiming, lost: bool) {
        if !lost && let Some(ring) = &mut self.ring {
            ring.free.push(prepared.slot);
        }
    }

    fn accept(
        &mut self,
        value: u64,
        prepared: PreparedBatchTiming,
        body_cbs: usize,
        submitted_ns: u64,
        timeline_id: u64,
    ) {
        if let Some(ring) = &mut self.ring {
            ring.pending.push_back(PendingBatchTiming {
                value,
                slot: prepared.slot,
                body_cbs,
                submitted_ns,
                timeline_id,
            });
        }
    }

    pub(in crate::device) fn retire(&mut self, completed: u64) {
        let Some(ring) = &mut self.ring else {
            return;
        };
        let vk = ring.renderer.device();
        while ring.pending.front().is_some_and(|e| e.value <= completed) {
            let entry = ring.pending.pop_front().unwrap();
            let first = entry.slot * 2;
            let mut ticks = [0u64; 2];
            let ok = unsafe {
                vk.get_query_pool_results(
                    ring.pool,
                    first,
                    &mut ticks,
                    vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
                )
            };
            if ok.is_ok() {
                let t0 = ticks[0] & ring.mask;
                let t1 = ticks[1] & ring.mask;
                let origin = *ring.origin_tick.get_or_insert(t0);
                let begin_gpu_ns =
                    ((t0.wrapping_sub(origin) & ring.mask) as f64 * ring.period).round() as u64;
                let end_gpu_ns =
                    ((t1.wrapping_sub(origin) & ring.mask) as f64 * ring.period).round() as u64;
                let gpu_ns =
                    ((t1.wrapping_sub(t0) & ring.mask) as f64 * ring.period).round() as u64;
                platform::frame_trace::event(
                    "nvn_gpu_batch",
                    format_args!(
                        "batch={} timeline={} cbs={} gpu_ns={} begin_gpu_ns={} end_gpu_ns={} submitted_ns={}",
                        entry.value,
                        entry.timeline_id,
                        entry.body_cbs,
                        gpu_ns,
                        begin_gpu_ns,
                        end_gpu_ns,
                        entry.submitted_ns,
                    ),
                );
            }
            unsafe { vk.reset_query_pool(ring.pool, first, 2) };
            ring.free.push(entry.slot);
        }
    }
}

impl Device {
    pub(in crate::device) fn enqueue(
        &mut self,
        buffers: Cow<'_, [vk::CommandBufferSubmitInfo<'_>]>,
        waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
        shaders: bool,
        timestamps: bool,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
    ) -> Result<Submission, Error> {
        self.enqueue_with_points(
            buffers,
            waits,
            Cuts::default(),
            shaders,
            timestamps,
            diagnostics,
        )
    }

    pub(in crate::device) fn enqueue_with_points(
        &mut self,
        buffers: Cow<'_, [vk::CommandBufferSubmitInfo<'_>]>,
        waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
        mut event_cuts: Cuts,
        shaders: bool,
        timestamps: bool,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
    ) -> Result<Submission, Error> {
        let uploads = self.mapped_uploads.encode(self)?;
        let Some(program) = uploads else {
            return self.enqueue_buffers(
                buffers,
                waits,
                event_cuts,
                shaders,
                timestamps,
                diagnostics,
            );
        };
        let commands = program.0.encoding()?.commands();
        let mut prefix: Vec<_> = commands
            .map(|command| vk::CommandBufferSubmitInfo::default().command_buffer(command))
            .collect();
        let count = prefix.len();
        let alongside_body = !buffers.is_empty();
        prefix.extend_from_slice(&buffers);
        let waits = waits
            .iter()
            .map(|&(at, wait)| (at + count, wait))
            .collect::<Vec<_>>();
        event_cuts.offset(count);
        match self.enqueue_buffers(
            Cow::Owned(prefix),
            &waits,
            event_cuts,
            shaders,
            timestamps,
            diagnostics,
        ) {
            Ok(receipt) => {
                self.mapped_uploads
                    .accepted(receipt.value, count, alongside_body);
                self.pending.push_back((receipt.value, program));
                Ok(receipt)
            }
            Err(error) => {
                if matches!(error, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) {
                    self.pending.push_back((u64::MAX, program));
                }
                Err(error)
            }
        }
    }

    fn enqueue_buffers(
        &mut self,
        mut buffers: Cow<'_, [vk::CommandBufferSubmitInfo<'_>]>,
        waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
        event_cuts: Cuts,
        shaders: bool,
        timestamps: bool,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
    ) -> Result<Submission, Error> {
        let value = self
            .submitted
            .checked_add(event_cuts.len() as u64 + 1)
            .ok_or(Error::Invalid("timeline exhausted"))?;
        self.timeline.check_alive()?;
        self.faults.status()?;
        if (!self.pending.is_empty() && value / 16 != self.submitted / 16)
            || self.batch_timestamps.needs_retire()
        {
            self.retire()?;
        }
        let tail_shaders = event_cuts.tail_shaders(shaders);
        let mut points = event_cuts.prepare(self, &mut buffers)?;
        let adjusted = points.adjust_waits(waits);
        let waits = adjusted.as_ref();
        let snapshot = if tail_shaders || !diagnostics.is_empty() {
            let slot = self
                .faults
                .prepare(&self.preparation.0.fault, diagnostics)?;
            if let Some(command) = slot.diagnostic_command() {
                buffers
                    .to_mut()
                    .push(vk::CommandBufferSubmitInfo::default().command_buffer(command));
            }
            if let Some(command) = slot.copy_command() {
                buffers
                    .to_mut()
                    .push(vk::CommandBufferSubmitInfo::default().command_buffer(command));
            }
            Some(slot)
        } else {
            None
        };
        let body_cbs = buffers.len();
        let epoch = if timestamps {
            let clock = self.timestamps.as_mut().expect("installed timestamp clock");
            let slot = self.timeline.track(clock.prepare())?;
            buffers.to_mut().insert(
                0,
                vk::CommandBufferSubmitInfo::default().command_buffer(slot.command),
            );
            Some(slot)
        } else {
            None
        };
        let gpu_timing = if platform::frame_trace::active() && body_cbs != 0 {
            if let Some(slot) = self.batch_timestamps.prepare(&self.ctx)? {
                let insert_at = usize::from(epoch.is_some());
                buffers.to_mut().insert(
                    insert_at,
                    vk::CommandBufferSubmitInfo::default().command_buffer(slot.begin_cmd),
                );
                Some(slot)
            } else {
                None
            }
        } else {
            None
        };
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(self.timeline.semaphore)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let deferred = self.deferred_graphics_wait;
        let own_wait = waits
            .first()
            .filter(|(at, wait)| *at == 0 && wait.semaphore == self.timeline.semaphore);
        let single;
        let mut merged = Cow::Borrowed(waits);
        if let Some(producer) = deferred {
            if let Some((_, existing)) = own_wait {
                if producer > existing.value {
                    merged.to_mut()[0].1.value = producer;
                }
            } else {
                single = [(0, self.graphics_wait_info(producer))];
                if waits.is_empty() {
                    merged = Cow::Borrowed(&single);
                } else {
                    let mut with_wait = Vec::with_capacity(waits.len() + 1);
                    with_wait.extend(single);
                    with_wait.extend_from_slice(waits);
                    merged = Cow::Owned(with_wait);
                }
            }
        }
        if gpu_timing.is_some() && merged.iter().any(|(at, _)| *at > 0) {
            for (at, _) in merged.to_mut().iter_mut() {
                if *at > 0 {
                    *at += 1;
                }
            }
        }
        let epoch_before_first_wait = own_wait.is_none() && deferred.is_none();
        let last_wait_at = merged
            .last()
            .map(|(at, _)| *at + usize::from(epoch.is_some() && (*at != 0 || epoch_before_first_wait)));
        let has_tail_snapshot_cmd = snapshot
            .as_ref()
            .is_some_and(|s| s.copy_command().is_some() || s.diagnostic_command().is_some());
        points.finish_positions(
            usize::from(epoch.is_some()) + usize::from(gpu_timing.is_some()),
            buffers.len(),
            has_tail_snapshot_cmd,
            last_wait_at,
            value,
        );
        let point_signals = points.signals(&self.timeline, value);
        if let Some(slot) = &gpu_timing {
            buffers
                .to_mut()
                .push(vk::CommandBufferSubmitInfo::default().command_buffer(slot.end_cmd));
        }
        let submitted = if point_signals.is_empty() {
            queue(
                &self.ctx,
                &buffers,
                &merged,
                epoch_before_first_wait,
                epoch.is_some(),
                &signals,
                value,
            )
        } else {
            queue_points(
                &self.ctx,
                &buffers,
                &merged,
                epoch_before_first_wait,
                epoch.is_some(),
                &point_signals,
                &signals,
                value,
            )
        };
        if let Err(error) = submitted {
            let lost = error == vk::Result::ERROR_DEVICE_LOST;
            points.cancel(&mut self.faults, lost);
            if let Some(slot) = gpu_timing {
                self.batch_timestamps.cancel(slot, lost);
            }
            if let Some(slot) = epoch {
                self.timestamps.as_mut().unwrap().cancel(slot, lost);
            }
            if let Some(snapshot) = snapshot {
                self.faults.cancel(snapshot, lost);
            }
            return self.timeline.track(Err(error.into()));
        }
        let trace_accepted_ns = if self.timeline.trace_id != 0 {
            platform::frame_trace::now_ns()
        } else {
            0
        };
        self.deferred_graphics_wait = None;
        if let Some(producer) = deferred {
            platform::frame_trace::event(
                "nvn_wait_carried",
                format_args!(
                    "producer={producer} batch={value} command_buffers={}",
                    buffers.len()
                ),
            );
        }
        self.submitted = value;
        self.ctx.work.submitted.store(value, Ordering::Relaxed);
        if let Some(slot) = gpu_timing {
            self.batch_timestamps.accept(
                value,
                slot,
                body_cbs,
                trace_accepted_ns,
                self.timeline.trace_id,
            );
        }
        if let Some(slot) = epoch {
            self.timestamps.as_mut().unwrap().accept(value, slot);
        }
        let event_points =
            points.accept(&self.timeline, &mut self.faults, value, trace_accepted_ns);
        if let Some(snapshot) = snapshot {
            self.faults.accept(value, snapshot);
        }
        Ok(Submission {
            timeline: self.timeline.clone(),
            value,
            trace_accepted_ns,
            verdict: self.faults.last.clone(),
            released_timestamps: None,
            event_points,
            host_points: None,
        })
    }
}
