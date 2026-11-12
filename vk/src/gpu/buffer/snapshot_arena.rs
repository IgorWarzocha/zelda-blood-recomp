//! Disjoint memory leases; VkBuffer coordinates and completion owners stay local.
use super::{accounting, memory};
use crate::Error;
use ash::vk;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};

const PAGE_BYTES: u64 = 16 * 1024 * 1024;
pub(in crate::gpu) const MAX_SLICE: u64 = 1024 * 1024;

#[derive(Default)]
pub(in crate::gpu) struct Arena {
    pages: Vec<Weak<Page>>,
    warm: Option<Arc<Page>>,
    requests: u64,
    allocations: u64,
}

struct Page {
    device: ash::Device,
    memory: vk::DeviceMemory,
    pointer: usize,
    memory_type: u32,
    addressable: bool,
    free: Mutex<BTreeMap<u64, u64>>,
    accounting: accounting::Allocation,
}

pub(in crate::gpu) struct Lease {
    page: Arc<Page>,
    pub(in crate::gpu) offset: u64,
    size: u64,
}

impl Arena {
    pub(in crate::gpu) fn allocate(
        &mut self,
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        requirements: vk::MemoryRequirements,
        addressable: bool,
        dedicated_buffer: Option<vk::Buffer>,
    ) -> Result<Lease, Error> {
        if !requirements.alignment.is_power_of_two() || requirements.size == 0 {
            return Err(Error::Memory);
        }
        self.pages.retain(|page| page.strong_count() != 0);
        self.requests += 1;
        let existing = self
            .pages
            .iter()
            .filter_map(Weak::upgrade)
            .find_map(|page| {
                if dedicated_buffer.is_some()
                    || requirements.memory_type_bits & (1 << page.memory_type) == 0
                    || (addressable && !page.addressable)
                {
                    return None;
                }
                page.allocate(requirements)
            });
        let lease = if let Some(lease) = existing {
            lease
        } else {
            let flags = vk::MemoryPropertyFlags::DEVICE_LOCAL
                | vk::MemoryPropertyFlags::HOST_VISIBLE
                | vk::MemoryPropertyFlags::HOST_COHERENT;
            let index = (0..props.memory_type_count.min(32))
                .find(|&i| {
                    requirements.memory_type_bits & (1 << i) != 0
                        && props.memory_types[i as usize]
                            .property_flags
                            .contains(flags)
                })
                .ok_or(Error::Memory)?;
            let size = if dedicated_buffer.is_some() {
                requirements.size
            } else {
                PAGE_BYTES.max(requirements.size)
            };
            let memory = memory::allocate_bound(
                device,
                props,
                vk::MemoryRequirements {
                    size,
                    memory_type_bits: 1 << index,
                    ..requirements
                },
                flags,
                vk::MemoryPropertyFlags::empty(),
                "buffer",
                addressable,
                dedicated_buffer,
            )?;
            let pointer =
                match unsafe { device.map_memory(memory, 0, size, vk::MemoryMapFlags::empty()) } {
                    Ok(pointer) => pointer as usize,
                    Err(error) => {
                        unsafe { device.free_memory(memory, None) };
                        eprintln!("vk snapshot arena map: {error:?}");
                        return Err(Error::Memory);
                    }
                };
            let page = Arc::new(Page {
                device: device.clone(),
                memory,
                pointer,
                memory_type: index,
                addressable,
                free: Mutex::new(BTreeMap::from([(0, size)])),
                accounting: accounting::Allocation::snapshot_page(size),
            });
            let lease = page.allocate(requirements).ok_or(Error::Memory)?;
            if dedicated_buffer.is_none() {
                self.pages.push(Arc::downgrade(&page));
                self.warm = Some(page);
            }
            self.allocations += 1;
            lease
        };
        if self.requests.is_power_of_two() || self.requests % 65536 == 0 {
            eprintln!(
                "vk.snapshot arena slices={} memory_allocations={} live_pages={} page_bytes={PAGE_BYTES}; distinct VkBuffers, aligned immutable memory leases, completion-owned reuse",
                self.requests,
                self.allocations,
                self.pages.len()
            );
        }
        Ok(lease)
    }

    pub(in crate::gpu) fn clear(&mut self) {
        self.warm = None;
        self.pages.clear();
    }
}

impl Page {
    fn allocate(self: &Arc<Self>, requirements: vk::MemoryRequirements) -> Option<Lease> {
        let mut free = self.free.lock().unwrap_or_else(|p| p.into_inner());
        let (base, size, offset, end) = free.iter().find_map(|(&base, &size)| {
            let offset =
                base.checked_add(requirements.alignment - 1)? & !(requirements.alignment - 1);
            let end = offset.checked_add(requirements.size)?;
            (end <= base.checked_add(size)?).then_some((base, size, offset, end))
        })?;
        free.remove(&base);
        if offset != base {
            free.insert(base, offset - base);
        }
        if end != base + size {
            free.insert(end, base + size - end);
        }
        Some(Lease {
            page: self.clone(),
            offset,
            size: requirements.size,
        })
    }
}

impl Lease {
    pub(in crate::gpu) fn memory(&self) -> vk::DeviceMemory {
        self.page.memory
    }
    pub(in crate::gpu) fn pointer(&self) -> usize {
        self.page.pointer + self.offset as usize
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Buffer::destroy is invoked only at its real completion boundary.
        let mut free = self.page.free.lock().unwrap_or_else(|p| p.into_inner());
        let mut base = self.offset;
        let mut size = self.size;
        if let Some((&prior, &len)) = free.range(..base).next_back() {
            if prior + len == base {
                free.remove(&prior);
                base = prior;
                size += len;
            }
        }
        if let Some(len) = free.remove(&(base + size)) {
            size += len;
        }
        assert!(
            free.insert(base, size).is_none(),
            "snapshot lease returned twice"
        );
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe {
            self.device.unmap_memory(self.memory);
            self.device.free_memory(self.memory, None);
        }
        self.accounting.release();
    }
}
