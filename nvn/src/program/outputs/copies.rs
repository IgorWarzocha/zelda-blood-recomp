//! Copy only issued query slots. Adjacent slots may share one WAIT copy.
use crate::{allocation::Span, context::Context};
use ash::vk::{self, Handle};
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

pub(in crate::program) struct Copy {
    pub pool: vk::QueryPool,
    pub slot: u32,
    pub timestamp: bool,
    pub raw: Span,
}

pub(in crate::program) fn record(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    mut copies: Vec<Copy>,
    buffer_work: &mut [u64; 4],
) -> (u64, u64, u64) {
    copies.sort_unstable_by_key(|row| (row.pool.as_raw(), row.slot));
    copies.dedup_by(|a, b| {
        a.pool == b.pool
            && a.slot == b.slot
            && a.raw.buffer.handle == b.raw.buffer.handle
            && a.raw.offset == b.raw.offset
    });
    let values = copies.len() as u64;
    // Compact the admitted rows in place. A retained run starts at its
    // first issued slot, and the result span records its full extent.
    copies.dedup_by(|copy, run| {
        if run.pool == copy.pool
            && u64::from(run.slot) + run.raw.len / 8 == u64::from(copy.slot)
            && run.raw.buffer.handle == copy.raw.buffer.handle
            && run.raw.offset + run.raw.len == copy.raw.offset
        {
            run.raw.len += copy.raw.len;
            true
        } else {
            false
        }
    });
    // A retained physical encoding may execute again. Its original result
    // storage cannot be overwritten until every earlier shader reader finishes.
    let mut barriers = copies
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
    super::synchronize_buffers(ctx, cmd, &barriers, buffer_work);
    let mut timestamp_calls = 0;
    for run in &copies {
        timestamp_calls += u64::from(run.timestamp);
        unsafe {
            ctx.vk.cmd_copy_query_pool_results(
                cmd,
                run.pool,
                run.slot,
                (run.raw.len / 8) as u32,
                run.raw.buffer.handle,
                run.raw.offset,
                8,
                vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
            );
        }
    }
    for barrier in &mut barriers {
        std::mem::swap(&mut barrier.src_stage_mask, &mut barrier.dst_stage_mask);
        std::mem::swap(&mut barrier.src_access_mask, &mut barrier.dst_access_mask);
    }
    super::synchronize_buffers(ctx, cmd, &barriers, buffer_work);
    (copies.len() as u64, values, timestamp_calls)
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
