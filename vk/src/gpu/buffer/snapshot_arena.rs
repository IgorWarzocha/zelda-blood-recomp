//! Mapped slabs; disjoint leases keep VkBuffer coordinates local.
use super::{accounting, memory};
use crate::Error;
use ash::vk;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};

pub(in crate::gpu) const MAX_SLICE: u64 = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::gpu) enum Kind {
    Snapshot,
    Upload,
    CachedCopySource,
    Readback,
    DescriptorHeap,
}

impl Kind {
    fn page_bytes(self) -> u64 {
        match self {
            Self::Snapshot => 16 * 1024 * 1024,
            Self::Upload => 64 * 1024 * 1024,
            Self::CachedCopySource => 16 * 1024 * 1024,
            Self::Readback => 4 * 1024 * 1024,
            Self::DescriptorHeap => 4 * 1024 * 1024,
        }
    }

    pub(in crate::gpu) fn role(self) -> accounting::Role {
        match self {
            Self::Snapshot => accounting::Role::Snapshot,
            Self::Upload | Self::CachedCopySource => accounting::Role::Upload,
            Self::Readback => accounting::Role::Readback,
            Self::DescriptorHeap => accounting::Role::DescriptorHeap,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::Upload => "upload",
            Self::CachedCopySource => "cached-copy-source",
            Self::Readback => "readback",
            Self::DescriptorHeap => "descriptor-heap",
        }
    }
}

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
    kind: Kind,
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
        kind: Kind,
    ) -> Result<Lease, Error> {
        if !requirements.alignment.is_power_of_two() || requirements.size == 0 {
            return Err(Error::Memory);
        }
        let flags = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let flags = match kind {
            Kind::Snapshot | Kind::DescriptorHeap => flags | vk::MemoryPropertyFlags::DEVICE_LOCAL,
            Kind::Upload | Kind::Readback => flags,
            Kind::CachedCopySource => flags | vk::MemoryPropertyFlags::HOST_CACHED,
        };
        let preferred = if kind == Kind::Readback {
            vk::MemoryPropertyFlags::HOST_CACHED
        } else {
            vk::MemoryPropertyFlags::empty()
        };
        let compatible = |i: u32| {
            requirements.memory_type_bits & (1 << i) != 0
                && props.memory_types[i as usize]
                    .property_flags
                    .contains(flags)
        };
        let index = if kind == Kind::Upload {
            (0..props.memory_type_count.min(32)).find(|&i| {
                compatible(i)
                    && !props.memory_types[i as usize]
                        .property_flags
                        .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
            })
        } else if kind == Kind::Readback {
            (0..props.memory_type_count.min(32)).find(|&i| {
                compatible(i)
                    && props.memory_types[i as usize]
                        .property_flags
                        .contains(preferred)
            })
        } else {
            None
        }
        .or_else(|| (0..props.memory_type_count.min(32)).find(|&i| compatible(i)))
        .ok_or(if kind == Kind::CachedCopySource {
            Error::Unsupported
        } else {
            Error::Memory
        })?;
        if kind == Kind::Upload {
            report_upload_type(props, index);
        }
        self.pages.retain(|page| page.strong_count() != 0);
        self.requests += 1;
        let existing = self
            .pages
            .iter()
            .filter_map(Weak::upgrade)
            .find_map(|page| {
                if dedicated_buffer.is_some()
                    || page.kind != kind
                    || page.memory_type != index
                    || (addressable && !page.addressable)
                {
                    return None;
                }
                page.allocate(requirements)
            });
        let lease = if let Some(lease) = existing {
            lease
        } else {
            let size = if dedicated_buffer.is_some() {
                requirements.size
            } else {
                kind.page_bytes().max(requirements.size)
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
                preferred,
                "buffer",
                addressable,
                dedicated_buffer,
            )?;
            let pointer =
                match unsafe { device.map_memory(memory, 0, size, vk::MemoryMapFlags::empty()) } {
                    Ok(pointer) => pointer as usize,
                    Err(error) => {
                        unsafe { device.free_memory(memory, None) };
                        eprintln!("vk {} arena map: {error:?}", kind.name());
                        return Err(Error::Memory);
                    }
                };
            let page = Arc::new(Page {
                device: device.clone(),
                memory,
                pointer,
                memory_type: index,
                kind,
                addressable,
                free: Mutex::new(BTreeMap::from([(0, size)])),
                accounting: accounting::Allocation::mapped_page(kind.role(), size),
            });
            let lease = page.allocate(requirements).ok_or(Error::Memory)?;
            if dedicated_buffer.is_none() {
                self.pages.push(Arc::downgrade(&page));
                // Retain at most one nominal slab, never an oversized request.
                if size <= kind.page_bytes() {
                    self.warm = Some(page);
                }
            }
            self.allocations += 1;
            lease
        };
        if self.requests.is_power_of_two() || self.requests % 65536 == 0 {
            eprintln!(
                "vk.{} arena slices={} memory_allocations={} live_pages={} page_bytes={}; distinct VkBuffers, aligned memory leases, completion-owned reuse",
                kind.name(),
                self.requests,
                self.allocations,
                self.pages.len(),
                kind.page_bytes()
            );
        }
        Ok(lease)
    }

    /// Drop only the allocator's wholly idle warm slab. Live lease pages
    /// remain indexed, even under memory pressure.
    pub(in crate::gpu) fn trim_idle(&mut self) -> bool {
        let idle = self.warm.as_ref().is_some_and(|page| Arc::strong_count(page) == 1);
        if idle {
            self.warm = None;
        }
        self.pages.retain(|page| page.strong_count() != 0);
        idle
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
            "mapped lease returned twice"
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

fn report_upload_type(props: &vk::PhysicalDeviceMemoryProperties, index: u32) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEEN: AtomicU32 = AtomicU32::new(0);
    if SEEN.fetch_or(1 << index, Ordering::Relaxed) & (1 << index) != 0 {
        return;
    }
    let kind = props.memory_types[index as usize];
    let local = kind
        .property_flags
        .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL);
    eprintln!(
        "vk upload arena memory: type={index} heap={} flags={:?} system_memory={} capability_fallback={local}; fallback only when no compatible non-device-local coherent type exists",
        kind.heap_index, kind.property_flags, !local
    );
}
