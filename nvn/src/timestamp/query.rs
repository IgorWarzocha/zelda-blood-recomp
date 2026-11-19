use super::{Engine, Report, buffer_barrier};
use crate::{Error, allocation::Buffer};
use ash::vk;
use std::sync::Arc;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P, QueryResultFlags as Q};

/// Query and raw output allocations are private to the sealed command list.
pub(crate) struct Batch {
    engine: Arc<Engine>,
    raw: Arc<Buffer>,
    pool: vk::QueryPool,
    count: u32,
}

impl Batch {
    pub fn new(engine: &Arc<Engine>, count: u32) -> Result<Self, Error> {
        let ctx = &engine.ctx;
        let raw = Buffer::new(ctx, u64::from(count) * 8, false)?;
        let pool = unsafe {
            ctx.vk.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(count),
                None,
            )
        }?;
        Ok(Self {
            engine: engine.clone(),
            raw,
            pool,
            count,
        })
    }

    pub fn begin(&self, cmd: vk::CommandBuffer) {
        // Reset defines query-specific dependencies both ways with any prior
        // execution of this same list; no global wait before a TOP timestamp.
        unsafe {
            self.engine
                .ctx
                .vk
                .cmd_reset_query_pool(cmd, self.pool, 0, self.count)
        }
    }

    pub fn report(&self, cmd: vk::CommandBuffer, op: &Report) {
        let e = &self.engine;
        let d = &e.ctx.vk;
        let offset = u64::from(op.slot) * 8;
        let raw = buffer_barrier(self.raw.handle, offset, 8);
        let dst = buffer_barrier(op.dst.buffer.handle, op.dst.offset, op.dst.len);
        let reuse = [raw
            .src_stage_mask(P::COMPUTE_SHADER)
            .src_access_mask(A::SHADER_STORAGE_READ)
            .dst_stage_mask(P::ALL_TRANSFER)
            .dst_access_mask(A::TRANSFER_WRITE)];
        let ready = [
            raw.src_stage_mask(P::ALL_TRANSFER)
                .src_access_mask(A::TRANSFER_WRITE)
                .dst_stage_mask(P::COMPUTE_SHADER)
                .dst_access_mask(A::SHADER_STORAGE_READ),
            dst.src_stage_mask(P::ALL_COMMANDS)
                .src_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)
                .dst_stage_mask(P::COMPUTE_SHADER)
                .dst_access_mask(A::SHADER_STORAGE_WRITE),
        ];
        let release = [dst
            .src_stage_mask(P::COMPUTE_SHADER)
            .src_access_mask(A::SHADER_STORAGE_WRITE)
            .dst_stage_mask(P::ALL_COMMANDS)
            .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)];
        let addresses = [
            e.epoch.address,
            self.raw.address + offset,
            op.dst.buffer.address + op.dst.offset,
        ];
        let push: [u8; 24] = std::array::from_fn(|i| addresses[i / 8].to_ne_bytes()[i % 8]);
        unsafe {
            d.cmd_write_timestamp2(
                cmd,
                if op.top {
                    P::TOP_OF_PIPE
                } else {
                    P::BOTTOM_OF_PIPE
                },
                self.pool,
                op.slot,
            );
            d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&reuse),
            );
            d.cmd_copy_query_pool_results(
                cmd,
                self.pool,
                op.slot,
                1,
                self.raw.handle,
                offset,
                8,
                Q::TYPE_64 | Q::WAIT,
            );
            d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&ready),
            );
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, e.pipeline);
            d.cmd_push_constants(cmd, e.layout, vk::ShaderStageFlags::COMPUTE, 0, &push);
            d.cmd_dispatch(cmd, 1, 1, 1);
            d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&release),
            );
        }
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        unsafe { self.engine.ctx.vk.destroy_query_pool(self.pool, None) }
    }
}
