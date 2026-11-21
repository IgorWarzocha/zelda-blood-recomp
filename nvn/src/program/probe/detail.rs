//! Replace one selected command buffer with its instrumented encoding.
use super::{Compiled, kind};
use crate::{Error, commands::Op, context::Context, program::stream};
use ash::vk;
use std::sync::Arc;

const MAX_OPS: usize = 64;

/// Never replace a program with guest timestamps or a one-shot scene operation.
pub(super) fn eligible(
    p: &Compiled,
    indirect_detail: bool,
    compute_detail: bool,
    draw_detail: bool,
) -> bool {
    let (mut dispatches, mut indirect, mut draws, mut tiles) = (0, 0, 0, false);
    for (i, op) in p.ops().enumerate() {
        if i >= MAX_OPS {
            return false;
        }
        match op {
            Op::Timestamp(_) | Op::SampleReport(..) | Op::SampleBoundary(..) | Op::Scene(_) => {
                return false;
            }
            Op::TileTransfer(_) => tiles = true,
            Op::Launch(l) if l.kind() == "draw" => draws += 1,
            Op::Launch(l) if l.kind() == "dispatch" => dispatches += 1,
            Op::Launch(l) if l.kind() == "dispatch_indirect" => indirect += 1,
            _ => {}
        }
    }
    if draw_detail {
        draws != 0
    } else if compute_detail {
        dispatches + indirect != 0
    } else if indirect_detail {
        indirect >= 4
    } else {
        dispatches >= 8 && tiles
    }
}

#[derive(Clone, Copy)]
pub(in crate::program) struct Marks {
    pool: vk::QueryPool,
    count: u32,
}

impl Marks {
    pub fn begin(self, ctx: &Context, cmd: vk::CommandBuffer) {
        unsafe { ctx.vk.cmd_reset_query_pool(cmd, self.pool, 0, self.count) };
        self.mark(ctx, cmd, 0);
    }

    pub fn mark(self, ctx: &Context, cmd: vk::CommandBuffer, at: u32) {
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
    pub fn record(p: &Compiled, slot: usize) -> Result<Self, Error> {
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
        let count = 2 * labels.len() as u32 + 1;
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
            let [begin, ready, end] = [ticks[2 * i], ticks[2 * i + 1], ticks[2 * i + 2]];
            eprintln!(
                "nvn.gpu_op batch={batch} slot={} op={i} kind={kind} phase={phase} owner={owner} ticks_begin={begin} ticks_ready={ready} ticks_end={end} period_ns={period} valid_bits={bits} prefix_ns={} op_ns={} scope=all_commands_envelope {meta}",
                self.slot,
                ns(begin, ready),
                ns(ready, end),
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
