//! Sealed programs lease disjoint ranges of the query pool and result buffer
//! together. A range cannot return until its last native program owner drops.
use crate::{Error, allocation::Buffer, context::Context};
use ash::vk::{self, Handle};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) const POOLED_SLOTS: u32 = 64;

pub(super) struct Page {
    pub raw: Arc<Buffer>,
    pub pool: vk::QueryPool,
}

impl Page {
    fn new(ctx: &Arc<Context>, count: u32) -> Result<Arc<Self>, Error> {
        let raw = Buffer::new(ctx, u64::from(count) * 8, false)?;
        let pool = unsafe {
            ctx.vk.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(count),
                None,
            )
        }?;
        Ok(Arc::new(Self { raw, pool }))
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
    class: Option<usize>,
}

#[derive(Default)]
pub(super) struct Storage {
    // Only pages with free space are indexed. Full pages belong to their
    // programs; at most one completely idle page is kept per size class.
    available: [BTreeMap<u64, (Arc<Page>, u64)>; 7],
    leases: u64,
    pages_created: u64,
}

impl Storage {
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
                class: None,
            }
        } else {
            let stride = count.next_power_of_two();
            let class = stride.trailing_zeros() as usize;
            let bucket = &mut self.available[class];
            if bucket.is_empty() {
                let page = Page::new(ctx, 64 * stride)?;
                bucket.insert(page.pool.as_raw(), (page, u64::MAX));
                self.pages_created += 1;
            }
            let mut entry = bucket.first_entry().unwrap();
            let (page, free) = entry.get_mut();
            let slot = free.trailing_zeros();
            *free &= !(1u64 << slot);
            let lease = Lease {
                page: page.clone(),
                first: slot * stride,
                class: Some(class),
            };
            if *free == 0 {
                entry.remove();
            }
            lease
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
        let Some(class) = lease.class else { return };
        let bucket = &mut self.available[class];
        let key = lease.page.pool.as_raw();
        let (_, free) = bucket.entry(key).or_insert_with(|| (lease.page.clone(), 0));
        let bit = 1u64 << (lease.first >> class);
        debug_assert_eq!(*free & bit, 0);
        *free |= bit;
        if *free == u64::MAX && bucket.len() > 1 {
            bucket.remove(&key);
        }
    }
}
