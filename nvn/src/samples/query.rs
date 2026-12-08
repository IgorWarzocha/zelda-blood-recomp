//! Native templates and their consumers share the original query lease.
//! The issue ledger drains unresolved results before that lease resets again.
use super::*;
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicU32, Ordering},
};

const PAGE_SLOTS: u32 = BATCH_QUERIES as u32;
const MAX_IDLE_PAGES: usize = 4;

struct Page {
    device: native_vk::graphics::RetainedDevice,
    pool: vk::QueryPool,
    raw: Arc<crate::allocation::Buffer>,
    host_reset: bool,
    in_use: AtomicU32,
}

impl Page {
    fn new(ctx: &Arc<Context>) -> Result<Arc<Self>, Error> {
        let raw = crate::allocation::Buffer::new(ctx, u64::from(PAGE_SLOTS) * 8, false)?;
        let device = &ctx.vk;
        let host_reset = crate::timestamp::host_query_reset(ctx);
        let pool = unsafe {
            device.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::OCCLUSION)
                    .query_count(PAGE_SLOTS),
                None,
            )
        }?;
        if host_reset {
            unsafe { device.reset_query_pool(pool, 0, PAGE_SLOTS) };
        }
        Ok(Arc::new(Self {
            device: ctx.renderer.clone(),
            pool,
            raw,
            host_reset,
            in_use: AtomicU32::new(0),
        }))
    }

    fn reset_used(&self, used: u32) {
        if self.host_reset && used != 0 {
            unsafe { self.device.device().reset_query_pool(self.pool, 0, used) };
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe { self.device.device().destroy_query_pool(self.pool, None) };
    }
}

/// Contiguous bump-allocating query page ring. Consecutive leases receive
/// adjacent indices on one `VkQueryPool`, collapsing `vkCmdCopyQueryPoolResults`
/// WAIT drains into one range per flush and bulk host-resetting retired pages.
#[derive(Default)]
pub(super) struct Slots {
    active: Option<(Arc<Page>, u32)>,
    idle_pages: VecDeque<Arc<Page>>,
    retired_pages: VecDeque<(Arc<Page>, u32)>,
}

struct Lease {
    owner: Samples,
    page: Arc<Page>,
    index: u32,
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Fast path: non-last lease on this page drops lock-free.
        if self.page.in_use.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        let evicted = {
            let mut slots = self.owner.0.slots.lock().unwrap();
            // Re-check under the pool lock so a concurrent `take` cannot race
            // with our bulk reset of `active` or recycled `retired_pages`.
            if self.page.in_use.load(Ordering::Acquire) != 0 {
                return;
            }
            if let Some((active, next)) = &mut slots.active
                && Arc::ptr_eq(active, &self.page)
            {
                let used = std::mem::replace(next, 0);
                active.reset_used(used);
                None
            } else if let Some(pos) = slots
                .retired_pages
                .iter()
                .position(|(p, _)| Arc::ptr_eq(p, &self.page))
            {
                let (page, used) = slots.retired_pages.remove(pos).unwrap();
                page.reset_used(used);
                if slots.idle_pages.len() < MAX_IDLE_PAGES {
                    slots.idle_pages.push_back(page);
                    None
                } else {
                    Some(page)
                }
            } else {
                None
            }
        };
        drop(evicted);
    }
}

#[derive(Clone)]
pub(crate) struct Query(Arc<Lease>);

impl Slots {
    fn rotate_active(&mut self) -> Option<Arc<Page>> {
        let (page, used) = self.active.take()?;
        if page.in_use.load(Ordering::Acquire) == 0 {
            page.reset_used(used);
            if self.idle_pages.len() < MAX_IDLE_PAGES {
                self.idle_pages.push_back(page);
                None
            } else {
                Some(page)
            }
        } else {
            self.retired_pages.push_back((page, used));
            None
        }
    }

    fn next_page(&mut self, ctx: &Arc<Context>) -> Result<Arc<Page>, Error> {
        if let Some(page) = self.idle_pages.pop_front() {
            return Ok(page);
        }
        if let Some(pos) = self
            .retired_pages
            .iter()
            .position(|(p, _)| p.in_use.load(Ordering::Acquire) == 0)
        {
            let (page, used) = self.retired_pages.remove(pos).unwrap();
            page.reset_used(used);
            return Ok(page);
        }
        Page::new(ctx)
    }

    fn take_contiguous(
        &mut self,
        owner: &Samples,
        count: u32,
        out: &mut Vec<Query>,
    ) -> Result<Option<Arc<Page>>, Error> {
        debug_assert!(count > 0 && count <= PAGE_SLOTS);
        let needs_rotate = self
            .active
            .as_ref()
            .is_none_or(|(_, next)| PAGE_SLOTS - *next < count);
        let evicted = if needs_rotate {
            let evicted = self.rotate_active();
            let page = self.next_page(&owner.0.ctx)?;
            self.active = Some((page, 0));
            evicted
        } else {
            None
        };
        let (page, next) = self.active.as_mut().unwrap();
        let first = *next;
        *next = first + count;
        page.in_use.fetch_add(count, Ordering::Relaxed);
        out.reserve(count as usize);
        for offset in 0..count {
            out.push(Query(Arc::new(Lease {
                owner: owner.clone(),
                page: page.clone(),
                index: first + offset,
            })));
        }
        Ok(evicted)
    }

    fn take(&mut self, owner: &Samples) -> Result<(Query, Option<Arc<Page>>), Error> {
        let mut out = Vec::with_capacity(1);
        let evicted = self.take_contiguous(owner, 1, &mut out)?;
        Ok((out.pop().unwrap(), evicted))
    }
}

impl Query {
    pub(crate) fn take_one(owner: &Samples) -> Result<Self, Error> {
        let (query, evicted) = owner.0.slots.lock().unwrap().take(owner)?;
        drop(evicted);
        Ok(query)
    }

    pub(crate) fn append(owner: &Samples, count: usize, out: &mut Vec<Self>) -> Result<(), Error> {
        let mut evicted = Vec::new();
        {
            let mut slots = owner.0.slots.lock().unwrap();
            let mut remaining = count;
            while remaining > 0 {
                let chunk = remaining.min(PAGE_SLOTS as usize) as u32;
                if let Some(page) = slots.take_contiguous(owner, chunk, out)? {
                    evicted.push(page);
                }
                remaining -= chunk as usize;
            }
        }
        drop(evicted);
        Ok(())
    }

    pub(crate) fn owner(&self) -> &Samples {
        &self.0.owner
    }

    pub(super) fn host_reset_supported(&self) -> bool {
        self.0.page.host_reset
    }

    pub(super) fn host_reset_run(&self, count: u32) {
        let _guard = self.0.owner.0.slots.lock().unwrap();
        let (pool, index) = self.location();
        unsafe {
            self.0
                .page
                .device
                .device()
                .reset_query_pool(pool, index, count)
        };
    }

    pub(super) fn identity(&self) -> usize {
        // Every use of one cached native command keeps this original lease.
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

    /// Raw query pool, slot index, buffer handle, device address, and byte offset without cloning `Arc<Buffer>`.
    #[inline]
    pub(crate) fn result_raw(&self) -> (vk::QueryPool, u32, vk::Buffer, u64, u64) {
        let (pool, index) = self.location();
        let offset = u64::from(index) * 8;
        (
            pool,
            index,
            self.0.page.raw.handle,
            self.0.page.raw.address,
            offset,
        )
    }

    pub(super) fn reset_run(&self, cmd: vk::CommandBuffer, count: u32) {
        let (pool, index) = self.location();
        unsafe {
            self.0
                .page
                .device
                .device()
                .cmd_reset_query_pool(cmd, pool, index, count)
        };
    }

    pub(crate) fn begin(&self, cmd: vk::CommandBuffer, precise: bool) {
        let (pool, index) = self.location();
        let flags = if precise {
            vk::QueryControlFlags::PRECISE
        } else {
            vk::QueryControlFlags::empty()
        };
        unsafe {
            self.0
                .page
                .device
                .device()
                .cmd_begin_query(cmd, pool, index, flags)
        };
    }

    pub(crate) fn end(&self, cmd: vk::CommandBuffer) {
        let (pool, index) = self.location();
        unsafe { self.0.page.device.device().cmd_end_query(cmd, pool, index) };
    }
}
