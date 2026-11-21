//! Resolve precise query results in bounded transfer batches and sums.
use super::*;
use crate::allocation::Span;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

pub(crate) struct Reduction {
    owner: Samples,
    queries: Vec<Query>,
}

fn barrier(span: &Span, src: P, reads: A, dst: P, writes: A) -> vk::BufferMemoryBarrier2<'static> {
    vk::BufferMemoryBarrier2::default()
        .buffer(span.buffer.handle)
        .offset(span.offset)
        .size(span.len)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .src_stage_mask(src)
        .src_access_mask(reads)
        .dst_stage_mask(dst)
        .dst_access_mask(writes)
}

impl Reduction {
    pub(super) fn new(owner: Samples, queries: Vec<Query>) -> Result<Arc<Self>, Error> {
        if queries.is_empty() {
            return Err(Error::Invalid("empty sample reduction"));
        }
        Ok(Arc::new(Self { owner, queries }))
    }

    pub(crate) fn query_count(&self) -> usize {
        self.queries.len()
    }

    pub(crate) fn batch_count(&self) -> usize {
        self.queries.len().div_ceil(BATCH_QUERIES)
    }

    pub(crate) fn queries(&self) -> &[Query] {
        &self.queries
    }

    pub(crate) fn record(&self, cmd: vk::CommandBuffer) {
        let i = &self.owner.0;
        let d = &i.ctx.vk;
        for queries in self.queries.chunks(BATCH_QUERIES) {
            let values = i.scratch.slice(0, queries.len() as u64 * 8);
            // All reductions for this counter share bounded storage. Queue
            // dependencies finish the preceding sum before the next copy.
            let before = [barrier(
                &values,
                P::COMPUTE_SHADER,
                A::SHADER_STORAGE_READ,
                P::ALL_TRANSFER,
                A::TRANSFER_WRITE,
            )];
            unsafe {
                d.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&before),
                );
                let mut first = 0;
                while first < queries.len() {
                    let (pool, start) = queries[first].location();
                    let mut end = first + 1;
                    while end < queries.len()
                        && queries[end].location() == (pool, start + (end - first) as u32)
                    {
                        end += 1;
                    }
                    d.cmd_copy_query_pool_results(
                        cmd,
                        pool,
                        start,
                        (end - first) as u32,
                        values.buffer.handle,
                        values.offset + first as u64 * 8,
                        8,
                        vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
                    );
                    first = end;
                }
                let ready = [
                    barrier(
                        &values,
                        P::ALL_TRANSFER,
                        A::TRANSFER_WRITE,
                        P::COMPUTE_SHADER,
                        A::SHADER_STORAGE_READ,
                    ),
                    barrier(
                        &i.words.span,
                        P::ALL_TRANSFER | P::COMPUTE_SHADER,
                        A::TRANSFER_READ
                            | A::TRANSFER_WRITE
                            | A::SHADER_STORAGE_READ
                            | A::SHADER_STORAGE_WRITE,
                        P::COMPUTE_SHADER,
                        A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                    ),
                ];
                d.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&ready),
                );
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, i.sum);
                let mut args = [0u8; 24];
                args[..8].copy_from_slice(&i.words.address().to_ne_bytes());
                args[8..16].copy_from_slice(&(values.buffer.address + values.offset).to_ne_bytes());
                args[16..20].copy_from_slice(&(queries.len() as u32).to_ne_bytes());
                d.cmd_push_constants(cmd, i.layout, vk::ShaderStageFlags::COMPUTE, 0, &args);
                d.cmd_dispatch(cmd, 1, 1, 1);
                let after = [barrier(
                    &i.words.span,
                    P::COMPUTE_SHADER,
                    A::SHADER_STORAGE_WRITE,
                    P::ALL_TRANSFER | P::COMPUTE_SHADER,
                    A::TRANSFER_READ
                        | A::TRANSFER_WRITE
                        | A::SHADER_STORAGE_READ
                        | A::SHADER_STORAGE_WRITE,
                )];
                d.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&after),
                );
            }
        }
    }
}
