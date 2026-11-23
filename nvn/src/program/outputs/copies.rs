//! Copy only issued query slots. Adjacent slots may share one WAIT copy.
use crate::{allocation::Span, context::Context};
use ash::vk::{self, Handle};
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

pub(in crate::program) struct Copy {
    pub pool: vk::QueryPool,
    pub slot: u32,
    pub raw: Span,
}

struct Run {
    pool: vk::QueryPool,
    first: u32,
    count: u32,
    raw: Span,
}

pub(in crate::program) fn record(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    mut copies: Vec<Copy>,
    buffer_work: &mut [u64; 4],
) -> (u64, u64) {
    copies.sort_unstable_by_key(|row| (row.pool.as_raw(), row.slot));
    copies.dedup_by(|a, b| {
        a.pool == b.pool
            && a.slot == b.slot
            && a.raw.buffer.handle == b.raw.buffer.handle
            && a.raw.offset == b.raw.offset
    });
    let values = copies.len() as u64;
    let mut runs: Vec<Run> = Vec::new();
    for copy in copies {
        if let Some(run) = runs.last_mut()
            && run.pool == copy.pool
            && run.first + run.count == copy.slot
            && run.raw.buffer.handle == copy.raw.buffer.handle
            && run.raw.offset + run.raw.len == copy.raw.offset
        {
            run.count += 1;
            run.raw.len += 8;
        } else {
            runs.push(Run {
                pool: copy.pool,
                first: copy.slot,
                count: 1,
                raw: copy.raw,
            });
        }
    }
    // A retained physical encoding may execute again. Its original result
    // storage cannot be overwritten until every earlier shader reader finishes.
    let before = runs
        .iter()
        .map(|run| {
            barrier(
                &run.raw,
                P::COMPUTE_SHADER,
                A::SHADER_STORAGE_READ,
                P::COPY,
                A::TRANSFER_WRITE,
            )
        })
        .collect::<Vec<_>>();
    super::synchronize_buffers(ctx, cmd, &before, buffer_work);
    for run in &runs {
        unsafe {
            ctx.vk.cmd_copy_query_pool_results(
                cmd,
                run.pool,
                run.first,
                run.count,
                run.raw.buffer.handle,
                run.raw.offset,
                8,
                vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
            );
        }
    }
    let after = runs
        .iter()
        .map(|run| {
            barrier(
                &run.raw,
                P::COPY,
                A::TRANSFER_WRITE,
                P::COMPUTE_SHADER,
                A::SHADER_STORAGE_READ,
            )
        })
        .collect::<Vec<_>>();
    super::synchronize_buffers(ctx, cmd, &after, buffer_work);
    (runs.len() as u64, values)
}

fn barrier(
    raw: &Span,
    src_stage: P,
    src_access: A,
    dst_stage: P,
    dst_access: A,
) -> vk::BufferMemoryBarrier2<'static> {
    vk::BufferMemoryBarrier2::default()
        .buffer(raw.buffer.handle)
        .offset(raw.offset)
        .size(raw.len)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .src_stage_mask(src_stage)
        .src_access_mask(src_access)
        .dst_stage_mask(dst_stage)
        .dst_access_mask(dst_access)
}
