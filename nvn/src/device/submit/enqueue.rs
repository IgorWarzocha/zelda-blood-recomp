//! Graphics queue acceptance and independent event completion points.
use super::*;
use std::collections::VecDeque;

const GPU_TIMING_RING_SLOTS: u32 = 64;
const GPU_TIMING_GROW_CHUNK: u32 = 16;

struct PendingBatchTiming {
    value: u64,
    slot: u32,
    body_cbs: usize,
    submitted_ns: u64,
    timeline_id: u64,
    pass_timings: Option<Vec<Arc<crate::program::pass_timing::PassTimings>>>,
}

pub(in crate::device) struct PreparedBatchTiming {
    pub(in crate::device) slot: u32,
    pub(in crate::device) begin_cmd: vk::CommandBuffer,
    pub(in crate::device) end_cmd: vk::CommandBuffer,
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
    pub(in crate::device) fn needs_retire(&self) -> bool {
        self.ring
            .as_ref()
            .is_some_and(|ring| ring.free.len() <= 4 && !ring.pending.is_empty())
    }

    pub(in crate::device) fn prepare(
        &mut self,
        ctx: &Context,
    ) -> Result<Option<PreparedBatchTiming>, Error> {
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

    pub(in crate::device) fn cancel(&mut self, prepared: PreparedBatchTiming, lost: bool) {
        if !lost && let Some(ring) = &mut self.ring {
            ring.free.push(prepared.slot);
        }
    }

    pub(in crate::device) fn accept(
        &mut self,
        value: u64,
        prepared: PreparedBatchTiming,
        body_cbs: usize,
        submitted_ns: u64,
        timeline_id: u64,
        pass_timings: Option<Vec<Arc<crate::program::pass_timing::PassTimings>>>,
    ) {
        if let Some(ring) = &mut self.ring {
            ring.pending.push_back(PendingBatchTiming {
                value,
                slot: prepared.slot,
                body_cbs,
                submitted_ns,
                timeline_id,
                pass_timings,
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
                if let Some(timings) = &entry.pass_timings {
                    crate::program::pass_timing::maybe_report_batch(entry.value, gpu_ns, timings);
                }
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
