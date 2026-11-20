use super::{Engine, Report, buffer_barrier, storage::Lease};
use crate::Error;
use ash::vk;
use std::sync::Arc;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P, QueryResultFlags as Q};

/// Query and raw output *ranges* are private to the sealed command list.
pub(crate) struct Batch {
    engine: Arc<Engine>,
    lease: Lease,
    count: u32,
}

impl Batch {
    pub fn new(engine: &Arc<Engine>, count: u32) -> Result<Self, Error> {
        let lease = engine.queries.lock().unwrap().take(&engine.ctx, count)?;
        Ok(Self {
            engine: engine.clone(),
            lease,
            count,
        })
    }

    pub fn begin(&self, cmd: vk::CommandBuffer) {
        // Reset defines query-specific dependencies both ways with any prior
        // execution of this same list; no global wait before a TOP timestamp.
        unsafe {
            self.engine.ctx.vk.cmd_reset_query_pool(
                cmd,
                self.lease.page.pool,
                self.lease.first,
                self.count,
            )
        }
    }

    pub fn report(&self, cmd: vk::CommandBuffer, op: &Report) {
        let e = &self.engine;
        let d = &e.ctx.vk;
        let slot = self.lease.first + op.slot;
        let page = &self.lease.page;
        let offset = u64::from(slot) * 8;
        let raw = buffer_barrier(page.raw.handle, offset, 8);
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
            page.raw.address + offset,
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
                page.pool,
                slot,
            );
            d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&reuse),
            );
            d.cmd_copy_query_pool_results(
                cmd,
                page.pool,
                slot,
                1,
                page.raw.handle,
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
        self.engine.queries.lock().unwrap().release(&self.lease);
    }
}
