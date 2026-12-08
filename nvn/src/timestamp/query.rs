use super::{Engine, Report, storage::Lease};
use crate::{Error, allocation::Span};
use ash::vk;
use std::sync::Arc;
use vk::PipelineStageFlags2 as P;

/// A source occurrence keeps its local indices inside a contiguous lease.
/// Its resolve readers keep that original reservation alive.
#[derive(Clone)]
pub(crate) struct Batch {
    owner: Arc<Owner>,
    first: u32,
    count: u32,
}

struct Owner {
    engine: Arc<Engine>,
    lease: Lease,
}

impl Batch {
    pub fn new(engine: &Arc<Engine>, count: u32) -> Result<Self, Error> {
        let lease = engine.queries.lock().unwrap().take(&engine.ctx, count)?;
        Ok(Self {
            first: lease.first,
            count,
            owner: Arc::new(Owner {
                engine: engine.clone(),
                lease,
            }),
        })
    }

    pub(crate) fn view(&self, offset: u32, count: u32) -> Self {
        assert!(offset <= self.count && count <= self.count - offset);
        Self {
            owner: self.owner.clone(),
            first: self.first + offset,
            count,
        }
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.owner.engine
    }

    pub fn slots(&self) -> (vk::QueryPool, u32, u32) {
        (self.owner.lease.page.pool, self.first, self.count)
    }

    pub fn host_reset_supported(&self) -> bool {
        self.owner.lease.page.host_reset
    }

    pub fn host_reset_run(&self, count: u32) {
        let owner = &self.owner;
        let _guard = owner.engine.queries.lock().unwrap();
        unsafe {
            owner
                .engine
                .ctx
                .vk
                .reset_query_pool(owner.lease.page.pool, self.first, count)
        };
    }

    pub fn reset_run(&self, cmd: vk::CommandBuffer, count: u32) {
        let owner = &self.owner;
        if owner.lease.page.host_reset {
            return;
        }
        // Fallback for devices without Vulkan 1.2 hostQueryReset.
        unsafe {
            owner
                .engine
                .ctx
                .vk
                .cmd_reset_query_pool(cmd, owner.lease.page.pool, self.first, count)
        }
    }

    pub fn sample(&self, cmd: vk::CommandBuffer, op: &Report) {
        let owner = &self.owner;
        debug_assert!(op.slot < self.count);
        unsafe {
            owner.engine.ctx.vk.cmd_write_timestamp2(
                cmd,
                if op.top {
                    P::TOP_OF_PIPE
                } else {
                    P::BOTTOM_OF_PIPE
                },
                owner.lease.page.pool,
                self.first + op.slot,
            );
        }
    }

    pub(crate) fn sample_slot(
        &self,
        cmd: vk::CommandBuffer,
        slot: u32,
        top: bool,
    ) -> (vk::QueryPool, u32, Span) {
        let owner = &self.owner;
        debug_assert!(slot < self.count);
        let abs_slot = self.first + slot;
        unsafe {
            owner.engine.ctx.vk.cmd_write_timestamp2(
                cmd,
                if top {
                    P::TOP_OF_PIPE
                } else {
                    P::BOTTOM_OF_PIPE
                },
                owner.lease.page.pool,
                abs_slot,
            );
        }
        (
            owner.lease.page.pool,
            abs_slot,
            Span {
                buffer: owner.lease.page.raw.clone(),
                offset: u64::from(abs_slot) * 8,
                len: 8,
            },
        )
    }

    pub(crate) fn sample_slot_raw(
        &self,
        cmd: vk::CommandBuffer,
        slot: u32,
        top: bool,
    ) -> (vk::QueryPool, u32, vk::Buffer, u64, u64) {
        let owner = &self.owner;
        debug_assert!(slot < self.count);
        let abs_slot = self.first + slot;
        unsafe {
            owner.engine.ctx.vk.cmd_write_timestamp2(
                cmd,
                if top {
                    P::TOP_OF_PIPE
                } else {
                    P::BOTTOM_OF_PIPE
                },
                owner.lease.page.pool,
                abs_slot,
            );
        }
        let offset = u64::from(abs_slot) * 8;
        (
            owner.lease.page.pool,
            abs_slot,
            owner.lease.page.raw.handle,
            offset,
            owner.lease.page.raw.address + offset,
        )
    }

    pub fn result(&self, op: &Report) -> (vk::QueryPool, u32, Span, u64) {
        let owner = &self.owner;
        debug_assert!(op.slot < self.count);
        let slot = self.first + op.slot;
        (
            owner.lease.page.pool,
            slot,
            Span {
                buffer: owner.lease.page.raw.clone(),
                offset: u64::from(slot) * 8,
                len: 8,
            },
            owner.engine.epoch.address,
        )
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.engine.queries.lock().unwrap().release(&self.lease);
    }
}
