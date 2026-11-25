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

pub(crate) struct Read {
    pub pool: vk::QueryPool,
    pub slot: u32,
    pub raw: Span,
    pub epoch: u64,
    _owner: Batch,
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

    pub fn reset_run(&self, cmd: vk::CommandBuffer, count: u32) {
        // Reset defines dependencies on this query incarnation, not a global wait.
        let owner = &self.owner;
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

    pub fn read(&self, op: &Report) -> Read {
        let owner = &self.owner;
        debug_assert!(op.slot < self.count);
        let slot = self.first + op.slot;
        Read {
            pool: owner.lease.page.pool,
            slot,
            raw: Span {
                buffer: owner.lease.page.raw.clone(),
                offset: u64::from(slot) * 8,
                len: 8,
            },
            epoch: owner.engine.epoch.address,
            _owner: self.clone(),
        }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.engine.queries.lock().unwrap().release(&self.lease);
    }
}
