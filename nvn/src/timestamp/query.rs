use super::{Engine, Report, storage::Lease};
use crate::{Error, allocation::Span};
use ash::vk;
use std::sync::Arc;
use vk::PipelineStageFlags2 as P;

/// A source occurrence and all of its resolve readers share the original lease.
#[derive(Clone)]
pub(crate) struct Batch(Arc<Owner>);

struct Owner {
    engine: Arc<Engine>,
    lease: Lease,
    count: u32,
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
        Ok(Self(Arc::new(Owner {
            engine: engine.clone(),
            lease,
            count,
        })))
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.0.engine
    }

    pub fn slots(&self) -> (vk::QueryPool, u32, u32) {
        let owner = &self.0;
        (owner.lease.page.pool, owner.lease.first, owner.count)
    }

    pub fn reset_run(&self, cmd: vk::CommandBuffer, count: u32) {
        // Reset defines dependencies on this query incarnation, not a global wait.
        let owner = &self.0;
        unsafe {
            owner.engine.ctx.vk.cmd_reset_query_pool(
                cmd,
                owner.lease.page.pool,
                owner.lease.first,
                count,
            )
        }
    }

    pub fn sample(&self, cmd: vk::CommandBuffer, op: &Report) {
        let owner = &self.0;
        unsafe {
            owner.engine.ctx.vk.cmd_write_timestamp2(
                cmd,
                if op.top {
                    P::TOP_OF_PIPE
                } else {
                    P::BOTTOM_OF_PIPE
                },
                owner.lease.page.pool,
                owner.lease.first + op.slot,
            );
        }
    }

    pub fn read(&self, op: &Report) -> Read {
        let owner = &self.0;
        let slot = owner.lease.first + op.slot;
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
