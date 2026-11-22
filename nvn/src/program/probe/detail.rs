//! Replace one selected command buffer with its instrumented encoding.
use super::{Compiled, kind};
use crate::{Error, commands::Op, context::Context, program::stream};
use ash::vk;
use std::sync::Arc;

const MAX_OPS: usize = 64;
const MAX_QUERY_OPS: usize = 256;
const MAX_DRAW_OPS: usize = 640;

/// Draw detail can include query-bearing bodies; both draw modes borrow the
/// original leases. Only query-draw selects for the shared-read-only class.
/// One-shot scenes cannot be recorded a second time.
pub(super) fn score(
    p: &Compiled,
    indirect_detail: bool,
    compute_detail: bool,
    draw_detail: bool,
    query_detail: bool,
) -> Option<usize> {
    if p.encoding().ok()?.generated_use().is_some() {
        // Expanding a generated region into original per-draw queries changes
        // the aggregate result consumed by its physical sample ledger.
        static DECLINED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let count = DECLINED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn.gpu_op_ineligible reason=generated-region count={count}; whole-program timing preserves generated execution and aggregate sample queries"
            );
        }
        return None;
    }
    let (mut dispatches, mut indirect, mut draws, mut tiles) = (0, 0, 0, false);
    let mut query_outputs = false;
    let mut shared_readonly_draws = 0;
    let query_leases = query_detail || draw_detail;
    let limit = if draw_detail {
        MAX_DRAW_OPS
    } else if query_detail {
        MAX_QUERY_OPS
    } else {
        MAX_OPS
    };
    for (i, op) in p.ops().enumerate() {
        if i >= limit {
            return None;
        }
        match op {
            Op::Scene(_) => return None,
            Op::Timestamp(_) | Op::SampleReport(..) | Op::SampleBoundary(..) => {
                if !query_leases {
                    return None;
                }
                query_outputs = true;
            }
            Op::TileTransfer(_) => tiles = true,
            Op::Launch(l) if l.kind() == "draw" => {
                draws += 1;
                // This opt-in sample follows retained physical roles, not a
                // shader or scene identity. Physical STORE bits are deliberately
                // irrelevant, so before/after store policies select the same class.
                if query_detail
                    && shared_readonly_draws < 8
                    && l.image_uses().iter().any(|use_| {
                        !use_.guest_write
                            && use_.access.intersects(
                                vk::AccessFlags2::COLOR_ATTACHMENT_READ
                                    | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ,
                            )
                            && use_.access.intersects(
                                vk::AccessFlags2::SHADER_SAMPLED_READ
                                    | vk::AccessFlags2::SHADER_STORAGE_READ,
                            )
                    })
                {
                    shared_readonly_draws += 1;
                }
            }
            Op::Launch(l) if l.kind() == "dispatch" => dispatches += 1,
            Op::Launch(l) if l.kind() == "dispatch_indirect" => indirect += 1,
            _ => {}
        }
    }
    let eligible = if query_detail {
        draws >= 32 && shared_readonly_draws >= 8 && query_outputs
    } else if draw_detail {
        draws != 0
    } else if compute_detail {
        dispatches + indirect != 0
    } else if indirect_detail {
        indirect >= 4
    } else {
        dispatches >= 8 && tiles
    };
    eligible.then_some(draws)
}

#[derive(Clone, Copy)]
pub(in crate::program) struct Marks {
    pool: vk::QueryPool,
    count: u32,
    split_outputs: bool,
}

impl Marks {
    pub fn begin(self, ctx: &Context, cmd: vk::CommandBuffer) {
        unsafe { ctx.vk.cmd_reset_query_pool(cmd, self.pool, 0, self.count) };
        self.mark(ctx, cmd, 0);
    }

    fn stride(self) -> u32 {
        if self.split_outputs { 3 } else { 2 }
    }

    pub fn after_outputs(self, ctx: &Context, cmd: vk::CommandBuffer, op: u32) {
        if self.split_outputs {
            self.mark(ctx, cmd, self.stride() * op + 1);
        }
    }

    pub fn ready(self, ctx: &Context, cmd: vk::CommandBuffer, op: u32) {
        self.mark(ctx, cmd, self.stride() * op + self.stride() - 1);
    }

    pub fn end(self, ctx: &Context, cmd: vk::CommandBuffer, op: u32) {
        self.mark(ctx, cmd, self.stride() * (op + 1));
    }

    pub fn finish(self, ctx: &Context, cmd: vk::CommandBuffer) {
        if self.split_outputs {
            self.mark(ctx, cmd, self.count - 1);
        }
    }

    fn mark(self, ctx: &Context, cmd: vk::CommandBuffer, at: u32) {
        unsafe {
            ctx.vk
                .cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::ALL_COMMANDS, self.pool, at);
        }
    }
}

pub(super) struct Detail {
    ctx: Arc<Context>,
    pool: vk::CommandPool,
    marks: Marks,
    labels: Vec<(&'static str, String)>,
    pub slot: usize,
    pub cmd: vk::CommandBuffer,
    body: Option<stream::Recorded>,
}

impl Detail {
    pub fn record(p: &Compiled, slot: usize, split_outputs: bool) -> Result<Self, Error> {
        let ctx = &p.ctx;
        let labels = p
            .ops()
            .map(|op| {
                let meta = match op {
                    Op::Launch(l) => l.diagnostic(),
                    Op::TileTransfer(t) => t.diagnostic(),
                    _ => String::new(),
                };
                (kind(op), meta)
            })
            .collect::<Vec<_>>();
        let stride = if split_outputs { 3 } else { 2 };
        let count = stride * labels.len() as u32 + 1 + u32::from(split_outputs);
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let mut detail = Self {
            ctx: ctx.clone(),
            pool,
            marks: Marks {
                pool: vk::QueryPool::null(),
                count,
                split_outputs,
            },
            labels,
            slot,
            cmd: vk::CommandBuffer::null(),
            body: None,
        };
        unsafe {
            detail.cmd = ctx.vk.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )?[0];
            detail.marks.pool = ctx.vk.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(count),
                None,
            )?;
        }
        detail.body = Some(stream::record(
            ctx,
            p.streams(),
            detail.cmd,
            &p.encoding()?.timestamps,
            Some(detail.marks),
            Some(&p.encoding()?.samples.slots),
            false,
        )?);
        Ok(detail)
    }

    pub fn report(&self, batch: u64, phase: u64, owner: u64, bits: u32, period: f64) {
        let mut ticks = vec![0u64; self.marks.count as usize];
        if let Err(e) = unsafe {
            self.ctx.vk.get_query_pool_results(
                self.marks.pool,
                0,
                &mut ticks,
                vk::QueryResultFlags::TYPE_64,
            )
        } {
            eprintln!(
                "nvn.gpu_op batch={batch} slot={} phase={phase} owner={owner} unavailable={e:?}",
                self.slot,
            );
            return;
        }
        let mask = u64::MAX >> (64 - bits);
        let ns = |a: u64, b: u64| ((b.wrapping_sub(a) & mask) as f64 * period).round() as u64;
        for (i, (kind, meta)) in self.labels.iter().enumerate() {
            let at = self.marks.stride() as usize * i;
            let begin = ticks[at];
            let ready = ticks[at + self.marks.stride() as usize - 1];
            let end = ticks[at + self.marks.stride() as usize];
            if self.marks.split_outputs {
                eprintln!(
                    "nvn.gpu_op batch={batch} slot={} op={i} kind={kind} phase={phase} owner={owner} ticks_begin={begin} ticks_outputs={} ticks_ready={ready} ticks_end={end} period_ns={period} valid_bits={bits} prefix_ns={} outputs_ns={} dependency_ns={} op_ns={} scope=all_commands_envelope {meta}",
                    self.slot,
                    ticks[at + 1],
                    ns(begin, ready),
                    ns(begin, ticks[at + 1]),
                    ns(ticks[at + 1], ready),
                    ns(ready, end),
                );
            } else {
                eprintln!(
                    "nvn.gpu_op batch={batch} slot={} op={i} kind={kind} phase={phase} owner={owner} ticks_begin={begin} ticks_ready={ready} ticks_end={end} period_ns={period} valid_bits={bits} prefix_ns={} op_ns={} scope=all_commands_envelope {meta}",
                    self.slot,
                    ns(begin, ready),
                    ns(ready, end),
                );
            }
        }
        if self.marks.split_outputs {
            let end = ticks[ticks.len() - 1];
            let begin = ticks[ticks.len() - 2];
            eprintln!(
                "nvn.gpu_tail batch={batch} slot={} phase={phase} owner={owner} ticks_begin={begin} ticks_end={end} period_ns={period} valid_bits={bits} ns={} scope=all_commands_envelope",
                self.slot,
                ns(begin, end),
            );
        }
        // The replacement retains its private helper tables and the original
        // guest query leases. Report its work, not an assumed helper expansion.
        if let Some(body) = &self.body {
            eprintln!(
                "nvn.gpu_detail batch={batch} slot={} phase={phase} owner={owner} guest_queries={} render_scopes={} render_continued={} color_store_none={} depth_store_none={} stencil_store_none={} cut_target={} cut_image={} cut_buffer={} cut_query_output={} cut_command={} cut_finish={} cut_store_policy={} sample_reports={} timestamp_outputs={} sample_resets={} query_flushes={} report_chunks={} report_query_copies={} report_query_values={} max_report_steps={} report_chunk_splits={} report_reduction_splits={} substitution=original_query_leases",
                self.slot,
                body.samples.slots.len(),
                body.rendering_work[0],
                body.rendering_work[1],
                body.rendering_work[6],
                body.rendering_work[7],
                body.rendering_work[8],
                body.rendering_cuts[0],
                body.rendering_cuts[1],
                body.rendering_cuts[2],
                body.rendering_cuts[3],
                body.rendering_cuts[4],
                body.rendering_cuts[5],
                body.rendering_cuts[6],
                body.query_work[0],
                body.query_work[1],
                body.query_work[2],
                body.query_work[3],
                body.report_work[0],
                body.report_work[1],
                body.report_work[2],
                body.report_work[4],
                body.report_work[5],
                body.report_work[6],
            );
        }
    }
}

impl Drop for Detail {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_command_pool(self.pool, None);
            self.ctx.vk.destroy_query_pool(self.marks.pool, None);
        }
    }
}
