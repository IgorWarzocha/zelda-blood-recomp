//! A retained encoding owns its query indices. The issue ledger drains an
//! unresolved prior use before the same encoding can reset those indices.
use super::*;

const PAGE_SLOTS: u32 = BATCH_QUERIES as u32;

struct Page {
    ctx: Arc<Context>,
    pool: vk::QueryPool,
    raw: Arc<crate::allocation::Buffer>,
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_query_pool(self.pool, None) };
    }
}

#[derive(Default)]
pub(super) struct Slots {
    free: Vec<(Arc<Page>, u32)>,
}

struct Lease {
    owner: Samples,
    page: Arc<Page>,
    index: u32,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.owner
            .0
            .slots
            .lock()
            .unwrap()
            .free
            .push((self.page.clone(), self.index));
    }
}

#[derive(Clone)]
pub(crate) struct Query(Arc<Lease>);

impl Query {
    pub(super) fn new(owner: &Samples) -> Result<Self, Error> {
        let mut slots = owner.0.slots.lock().unwrap();
        if slots.free.is_empty() {
            let raw =
                crate::allocation::Buffer::new(&owner.0.ctx, u64::from(PAGE_SLOTS) * 8, false)?;
            let device = &owner.0.ctx.vk;
            let pool = unsafe {
                device.create_query_pool(
                    &vk::QueryPoolCreateInfo::default()
                        .query_type(vk::QueryType::OCCLUSION)
                        .query_count(PAGE_SLOTS),
                    None,
                )
            }?;
            let page = Arc::new(Page {
                ctx: owner.0.ctx.clone(),
                pool,
                raw,
            });
            slots
                .free
                .extend((0..PAGE_SLOTS).rev().map(|index| (page.clone(), index)));
        }
        let (page, index) = slots.free.pop().unwrap();
        Ok(Self(Arc::new(Lease {
            owner: owner.clone(),
            page,
            index,
        })))
    }

    pub(super) fn owner(&self) -> &Samples {
        &self.0.owner
    }

    pub(super) fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    pub(super) fn location(&self) -> (vk::QueryPool, u32) {
        (self.0.page.pool, self.0.index)
    }

    /// The original query lease owns its exact result slot through every reader.
    pub(crate) fn result(&self) -> (vk::QueryPool, u32, crate::allocation::Span) {
        let (pool, index) = self.location();
        let span = crate::allocation::Span {
            buffer: self.0.page.raw.clone(),
            offset: u64::from(index) * 8,
            len: 8,
        };
        (pool, index, span)
    }

    pub(super) fn reset(&self, cmd: vk::CommandBuffer) {
        let (pool, index) = self.location();
        unsafe {
            self.owner()
                .0
                .ctx
                .vk
                .cmd_reset_query_pool(cmd, pool, index, 1)
        };
    }

    pub(super) fn begin(&self, cmd: vk::CommandBuffer) {
        let (pool, index) = self.location();
        unsafe {
            self.owner()
                .0
                .ctx
                .vk
                .cmd_begin_query(cmd, pool, index, vk::QueryControlFlags::PRECISE)
        };
    }

    pub(super) fn end(&self, cmd: vk::CommandBuffer) {
        let (pool, index) = self.location();
        unsafe { self.owner().0.ctx.vk.cmd_end_query(cmd, pool, index) };
    }
}
