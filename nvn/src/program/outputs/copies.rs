//! Copy only issued query slots. Adjacent slots may share one WAIT copy.
use super::super::encode::synchronize_buffers_with;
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
    mut acquire: Vec<vk::BufferMemoryBarrier2<'_>>,
    retained: Option<vk::MemoryBarrier2<'_>>,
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
    if retained.is_none() && !copies.is_empty() {
        // Ordinary encodings and ledger companions can reuse result words
        // without physical retirement. The private inputs only need WAR
        // execution order here; the earlier copy's release made its writes
        // available. The precise COPY -> COMPUTE edges stay below.
        let war = vk::MemoryBarrier2::default()
            .src_stage_mask(P::COMPUTE_SHADER)
            .dst_stage_mask(P::COPY);
        synchronize_buffers_with(ctx, cmd, &[], std::slice::from_ref(&war), buffer_work);
    }
    // A tape's owned query slots are used at most once by its report rows
    // per execution. Trailing queries alone go to the issue ledger, and
    // tape replay requires physically retired execution.
    acquire.reserve(copies.len());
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
        acquire.push(
            vk::BufferMemoryBarrier2::default()
                .buffer(run.raw.buffer.handle)
                .offset(run.raw.offset)
                .size(run.raw.len)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .src_stage_mask(P::COPY)
                .src_access_mask(A::TRANSFER_WRITE)
                .dst_stage_mask(P::COMPUTE_SHADER)
                .dst_access_mask(A::SHADER_STORAGE_READ),
        );
    }
    // Query copies touch only private results, so report guest/counter
    // dependencies can share this acquire without delaying the copies.
    synchronize_buffers_with(ctx, cmd, &acquire, retained.as_slice(), buffer_work);
    (copies.len() as u64, values, timestamp_calls)
}
