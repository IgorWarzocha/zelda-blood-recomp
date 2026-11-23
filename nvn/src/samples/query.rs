//! Physical query slots outlive native templates without retaining Context.
//! Current counter consumers keep semantic leases, and the issue ledger drains
//! unresolved results before another binding resets the same physical identity.
use super::*;
use std::sync::Weak;

const PAGE_SLOTS: u32 = BATCH_QUERIES as u32;

struct Page {
    device: native_vk::graphics::RetainedDevice,
    pool: vk::QueryPool,
    raw: Weak<crate::allocation::Buffer>,
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe { self.device.device().destroy_query_pool(self.pool, None) };
    }
}

#[derive(Default)]
pub(super) struct Slots {
    free: Vec<(Arc<Page>, u32)>,
    // The semantic counter owns result buffers, which retain Context. An idle
    // native template holds only a physical slot and cannot keep these alive.
    result_pages: Vec<Arc<crate::allocation::Buffer>>,
}

struct Physical {
    owner: Weak<Inner>,
    page: Arc<Page>,
    index: u32,
}

impl Drop for Physical {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            owner
                .slots
                .lock()
                .unwrap()
                .free
                .push((self.page.clone(), self.index));
        }
    }
}

struct Lease {
    owner: Samples,
    physical: Arc<Physical>,
    raw: Arc<crate::allocation::Buffer>,
}

/// A native command may retain its exact query slot without retaining the
/// original counter or Context. This is not permission to overwrite a result.
#[derive(Clone)]
pub(crate) struct RetainedQuery(Arc<Physical>);

impl RetainedQuery {
    pub(crate) fn matches(&self, owner: &Samples) -> bool {
        self.0.owner.as_ptr() == Arc::as_ptr(&owner.0)
    }

    /// A new semantic lease shares the physical identity used by Ledger.
    /// Submission must still resolve any pending earlier use before resetting.
    pub(crate) fn bind(&self, owner: &Samples) -> Option<Query> {
        if !self.matches(owner) {
            return None;
        }
        Some(Query(Arc::new(Lease {
            owner: owner.clone(),
            physical: self.0.clone(),
            raw: self.0.page.raw.upgrade()?,
        })))
    }
}

#[derive(Clone)]
pub(crate) struct Query(Arc<Lease>);

impl Slots {
    fn take(&mut self, owner: &Samples) -> Result<Query, Error> {
        if self.free.is_empty() {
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
                device: owner.0.ctx.renderer.clone(),
                pool,
                raw: Arc::downgrade(&raw),
            });
            self.result_pages.push(raw);
            self.free
                .extend((0..PAGE_SLOTS).rev().map(|index| (page.clone(), index)));
        }
        let (page, index) = self.free.pop().unwrap();
        let raw = page.raw.upgrade().expect("live counter query result page");
        Ok(Query(Arc::new(Lease {
            owner: owner.clone(),
            physical: Arc::new(Physical {
                owner: Arc::downgrade(&owner.0),
                page,
                index,
            }),
            raw,
        })))
    }
}

impl Query {
    pub(crate) fn new(owner: &Samples) -> Result<Self, Error> {
        owner.0.slots.lock().unwrap().take(owner)
    }

    pub(super) fn append(owner: &Samples, count: usize, out: &mut Vec<Self>) -> Result<(), Error> {
        let mut slots = owner.0.slots.lock().unwrap();
        for _ in 0..count {
            out.push(slots.take(owner)?);
        }
        Ok(())
    }

    pub(crate) fn retain(&self) -> RetainedQuery {
        RetainedQuery(self.0.physical.clone())
    }

    pub(crate) fn owner(&self) -> &Samples {
        &self.0.owner
    }

    pub(super) fn identity(&self) -> usize {
        // Different bindings of one cached primary must trigger the same
        // ledger overwrite check, even after its preceding draw has retired.
        Arc::as_ptr(&self.0.physical) as usize
    }

    pub(super) fn location(&self) -> (vk::QueryPool, u32) {
        (self.0.physical.page.pool, self.0.physical.index)
    }

    /// The original query lease owns its exact result slot through every reader.
    pub(crate) fn result(&self) -> (vk::QueryPool, u32, crate::allocation::Span) {
        let (pool, index) = self.location();
        let span = crate::allocation::Span {
            buffer: self.0.raw.clone(),
            offset: u64::from(index) * 8,
            len: 8,
        };
        (pool, index, span)
    }

    pub(crate) fn reset(&self, cmd: vk::CommandBuffer) {
        self.reset_run(cmd, 1);
    }

    pub(super) fn reset_run(&self, cmd: vk::CommandBuffer, count: u32) {
        let (pool, index) = self.location();
        unsafe {
            self.0
                .physical
                .page
                .device
                .device()
                .cmd_reset_query_pool(cmd, pool, index, count)
        };
    }

    pub(crate) fn begin(&self, cmd: vk::CommandBuffer) {
        let (pool, index) = self.location();
        unsafe {
            self.0.physical.page.device.device().cmd_begin_query(
                cmd,
                pool,
                index,
                vk::QueryControlFlags::PRECISE,
            )
        };
    }

    pub(crate) fn end(&self, cmd: vk::CommandBuffer) {
        let (pool, index) = self.location();
        unsafe {
            self.0
                .physical
                .page
                .device
                .device()
                .cmd_end_query(cmd, pool, index)
        };
    }
}
