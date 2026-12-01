//! Sealed programs lease disjoint contiguous ranges of a 4096-slot timestamp
//! page ring. A page resets in bulk once its last native program owner drops.
use crate::{Error, allocation::Buffer, context::Context};
use ash::vk;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

pub(crate) const POOLED_SLOTS: u32 = 4096;
const MAX_IDLE_PAGES: usize = 4;

pub(super) struct Page {
    pub raw: Arc<Buffer>,
    pub pool: vk::QueryPool,
    pub host_reset: bool,
    in_use: AtomicU32,
}

impl Page {
    fn new(ctx: &Arc<Context>, count: u32) -> Result<Arc<Self>, Error> {
        let raw = Buffer::new(ctx, u64::from(count) * 8, false)?;
        let host_reset = super::host_query_reset(ctx);
        let pool = unsafe {
            ctx.vk.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(count),
                None,
            )
        }?;
        if host_reset {
            unsafe { ctx.vk.reset_query_pool(pool, 0, count) };
        }
        Ok(Arc::new(Self {
            raw,
            pool,
            host_reset,
            in_use: AtomicU32::new(0),
        }))
    }

    fn reset_used(&self, used: u32) {
        if self.host_reset && used != 0 {
            unsafe { self.raw.ctx.vk.reset_query_pool(self.pool, 0, used) };
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe { self.raw.ctx.vk.destroy_query_pool(self.pool, None) }
    }
}

pub(super) struct Lease {
    pub page: Arc<Page>,
    pub first: u32,
    pooled: bool,
}

#[derive(Default)]
pub(super) struct Storage {
    active: Option<(Arc<Page>, u32)>,
    idle_pages: VecDeque<Arc<Page>>,
    retired_pages: VecDeque<(Arc<Page>, u32)>,
    leases: u64,
    pages_created: u64,
}

impl Storage {
    fn rotate_active(&mut self) {
        let Some((page, used)) = self.active.take() else {
            return;
        };
        if page.in_use.load(Ordering::Acquire) == 0 {
            page.reset_used(used);
            if self.idle_pages.len() < MAX_IDLE_PAGES {
                self.idle_pages.push_back(page);
            }
        } else {
            self.retired_pages.push_back((page, used));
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
        self.pages_created += 1;
        Page::new(ctx, POOLED_SLOTS)
    }

    pub fn take(&mut self, ctx: &Arc<Context>, count: u32) -> Result<Lease, Error> {
        if count == 0 {
            return Err(Error::Invalid("empty timestamp query range"));
        }
        let lease = if count > POOLED_SLOTS {
            let page = Page::new(ctx, count)?;
            self.pages_created += 1;
            Lease {
                page,
                first: 0,
                pooled: false,
            }
        } else {
            let needs_rotate = self
                .active
                .as_ref()
                .is_none_or(|(_, next)| POOLED_SLOTS - *next < count);
            if needs_rotate {
                self.rotate_active();
                let page = self.next_page(ctx)?;
                self.active = Some((page, 0));
            }
            let (page, next) = self.active.as_mut().unwrap();
            let first = *next;
            *next = first + count;
            page.in_use.fetch_add(1, Ordering::Relaxed);
            Lease {
                page: page.clone(),
                first,
                pooled: true,
            }
        };
        self.leases += 1;
        if self.leases >= 1024 && self.leases.is_power_of_two() {
            eprintln!(
                "nvn.timestamp_storage sealed_leases={} native_pages_created={}",
                self.leases, self.pages_created
            );
        }
        Ok(lease)
    }

    pub fn release(&mut self, lease: &Lease) {
        if !lease.pooled {
            return;
        }
        let prev = lease.page.in_use.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(prev > 0);
        if prev != 1 {
            return;
        }
        if let Some((active, next)) = &mut self.active
            && Arc::ptr_eq(active, &lease.page)
        {
            let used = std::mem::replace(next, 0);
            active.reset_used(used);
        } else if let Some(pos) = self
            .retired_pages
            .iter()
            .position(|(p, _)| Arc::ptr_eq(p, &lease.page))
        {
            let (page, used) = self.retired_pages.remove(pos).unwrap();
            page.reset_used(used);
            if self.idle_pages.len() < MAX_IDLE_PAGES {
                self.idle_pages.push_back(page);
            }
        }
    }
}
