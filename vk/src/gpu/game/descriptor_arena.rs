//! Bulk allocation, with each immutable set leased to its actual consumer.
use super::{GameRenderer, submission::DeviceLifetime};
use crate::Error;
use ash::vk;
use std::sync::Arc;

const MAX_SETS: u32 = 64;
const DESCRIPTORS_PER_PAGE: u32 = 4096;

struct Pool {
    handle: vk::DescriptorPool,
    lifetime: Arc<DeviceLifetime>,
}

impl Drop for Pool {
    fn drop(&mut self) {
        // Every used set retains its own Arc in the consuming body's releases.
        // A prefix may retire the allocator page before a later body uses a set.
        unsafe {
            self.lifetime
                .logical
                .device
                .destroy_descriptor_pool(self.handle, None);
        }
    }
}

pub(super) struct Page {
    pool: Arc<Pool>,
    available: Vec<vk::DescriptorSet>,
}

pub(super) struct Lease {
    pool: Arc<Pool>,
    pub set: vk::DescriptorSet,
}

impl Lease {
    pub fn pool(&self) -> vk::DescriptorPool {
        self.pool.handle
    }
}

impl Page {
    fn new(
        lifetime: Arc<DeviceLifetime>,
        layout: vk::DescriptorSetLayout,
        sizes: &[vk::DescriptorPoolSize],
    ) -> Result<Self, Error> {
        let descriptors = sizes.iter().try_fold(0u32, |sum, size| {
            sum.checked_add(size.descriptor_count).ok_or(Error::Memory)
        })?;
        // Large guest arrays keep their full size. Only the number of spare
        // sets changes so bulk allocation cannot amplify one large layout 64x.
        let count = (DESCRIPTORS_PER_PAGE / descriptors.max(1)).clamp(1, MAX_SETS);
        let sizes: Result<Vec<_>, Error> = sizes
            .iter()
            .map(|size| {
                Ok(vk::DescriptorPoolSize::default()
                    .ty(size.ty)
                    .descriptor_count(
                        size.descriptor_count
                            .checked_mul(count)
                            .ok_or(Error::Memory)?,
                    ))
            })
            .collect();
        let device = &lifetime.logical.device;
        let handle = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(count)
                    .pool_sizes(&sizes?),
                None,
            )
        }
        .map_err(|result| failure("create_pool", result))?;
        let pool = Arc::new(Pool { handle, lifetime });
        let layouts = vec![layout; count as usize];
        let available = unsafe {
            pool.lifetime.logical.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(handle)
                    .set_layouts(&layouts),
            )
        }
        .map_err(|result| failure("allocate_sets", result))?;
        Ok(Self { pool, available })
    }

    fn take(&mut self) -> Option<Lease> {
        self.available.pop().map(|set| Lease {
            pool: self.pool.clone(),
            set,
        })
    }
}

fn failure(operation: &'static str, result: vk::Result) -> Error {
    Error::DescriptorAllocation {
        operation,
        result: result.as_raw(),
    }
}

impl GameRenderer {
    pub(super) fn allocate_descriptor_set(
        &mut self,
        layout: vk::DescriptorSetLayout,
        sizes: &[vk::DescriptorPoolSize],
    ) -> Result<Lease, Error> {
        if layout == vk::DescriptorSetLayout::null() {
            return Err(Error::Phase);
        }
        // Keep compatible draw instances open. This allocates host objects and
        // records no command, barrier, completion or guest operation.
        self.draw_recording_command()?;
        let pages = &mut self
            .submissions
            .recording
            .as_mut()
            .ok_or(Error::Phase)?
            .descriptor_pages;
        if let Some(lease) = pages.get_mut(&layout).and_then(Page::take) {
            return Ok(lease);
        }
        let mut page = Page::new(self.lifetime.clone(), layout, sizes)?;
        let lease = page.take().ok_or(Error::Phase)?;
        // Layout handles cannot be recycled inside this body's lifetime. End
        // this lookup scope at sealing instead of caching naked handles forever.
        pages.insert(layout, page);
        Ok(lease)
    }

    pub(super) fn retain_descriptor_set(&mut self, lease: Lease) {
        self.defer_release(move |_| drop(lease));
    }
}
