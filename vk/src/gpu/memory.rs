//! Device memory through AMD VMA (vk-mem 0.5, VulkanMemoryAllocator 3.3).
//!
//! Host maps stay `HOST_COHERENT`.
//! vk-mem 0.5 cannot attach a per-allocation `VkMemoryAllocateInfo` pNext, so
//! DMA-BUF and host-pointer imports stay direct `vkAllocateMemory`.

use ash::vk::{self, Handle};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, RwLock, Weak},
};
use vk_mem::{Alloc, AllocationCreateFlags, AllocationCreateInfo, MemoryUsage};

use crate::error::Error;

/// One Vulkan memory block. Interested leases share this identity so a
/// cache charges its backing once.
pub struct BlockLive {
    pub bytes: u64,
}

impl BlockLive {
    pub fn new(bytes: u64) -> Self {
        Self { bytes }
    }
}

struct Inner {
    allocator: vk_mem::Allocator,
    blocks: Mutex<HashMap<u64, Weak<BlockLive>>>,
}

pub struct DeviceAllocator {
    inner: RwLock<Option<Arc<Inner>>>,
    props: vk::PhysicalDeviceMemoryProperties,
    coherent_system_bits: u32,
    budget: bool,
}

pub struct GpuAllocation {
    inner: Arc<Inner>,
    allocation: vk_mem::Allocation,
    pub memory: vk::DeviceMemory,
    pub offset: u64,
    pub size: u64,
    pub memory_type: u32,
    block_bytes: u64,
    pub flags: vk::MemoryPropertyFlags,
    pub mapped: Option<usize>,
}

impl GpuAllocation {
    pub fn block_witness(&self) -> Arc<BlockLive> {
        let id = self.memory.as_raw();
        let mut blocks = self.inner.blocks.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(live) = blocks.get(&id).and_then(Weak::upgrade) {
            return live;
        }
        // Sweep on new block identities, not every allocation from a live block.
        if blocks.len() >= blocks.capacity() {
            blocks.retain(|_, weak| weak.strong_count() != 0);
        }
        let live = Arc::new(BlockLive::new(self.block_bytes));
        blocks.insert(id, Arc::downgrade(&live));
        live
    }

    pub unsafe fn bind_buffer(&self, buffer: vk::Buffer) -> Result<(), vk::Result> {
        unsafe {
            self.inner
                .allocator
                .bind_buffer_memory(&self.allocation, buffer)
        }
    }

    pub unsafe fn bind_image(&self, image: vk::Image) -> Result<(), vk::Result> {
        unsafe {
            self.inner
                .allocator
                .bind_image_memory(&self.allocation, image)
        }
    }
}

impl Drop for GpuAllocation {
    fn drop(&mut self) {
        unsafe { self.inner.allocator.free_memory(&mut self.allocation) };
    }
}

impl std::fmt::Debug for GpuAllocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.memory.fmt(f)
    }
}

pub struct Request {
    pub required: vk::MemoryPropertyFlags,
    pub preferred: vk::MemoryPropertyFlags,
    pub memory_type_bits: u32,
    pub dedicated: bool,
    pub map: bool,
}

impl DeviceAllocator {
    pub(super) unsafe fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        physical: vk::PhysicalDevice,
        budget: bool,
        buffer_device_address: bool,
    ) -> Result<Self, vk::Result> {
        let mut flags = vk_mem::AllocatorCreateFlags::empty();
        if budget {
            flags |= vk_mem::AllocatorCreateFlags::EXT_MEMORY_BUDGET;
        }
        if buffer_device_address {
            flags |= vk_mem::AllocatorCreateFlags::BUFFER_DEVICE_ADDRESS;
        }
        let mut info = vk_mem::AllocatorCreateInfo::new(instance, device, physical);
        info.flags = flags;
        info.vulkan_api_version = super::instance::API_VERSION;
        let allocator = unsafe { vk_mem::Allocator::new(info) }?;
        let props = *unsafe { allocator.get_memory_properties() };
        Ok(Self {
            inner: RwLock::new(Some(Arc::new(Inner {
                allocator,
                blocks: Mutex::new(HashMap::new()),
            }))),
            props,
            coherent_system_bits: coherent_system_bits(&props),
            budget,
        })
    }

    fn inner(&self) -> Result<Arc<Inner>, vk::Result> {
        self.inner
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or(vk::Result::ERROR_DEVICE_LOST)
    }

    /// The logical device may be destroyed only after VMA and all its leases.
    pub(in crate::gpu) fn shutdown(&self) -> bool {
        let mut slot = self.inner.write().unwrap_or_else(|p| p.into_inner());
        if slot
            .as_ref()
            .is_some_and(|inner| Arc::strong_count(inner) != 1)
        {
            return false;
        }
        drop(slot.take());
        true
    }

    fn place(&self, request: Request) -> AllocationCreateInfo {
        let mut flags = AllocationCreateFlags::empty();
        if request.dedicated {
            flags |= AllocationCreateFlags::DEDICATED_MEMORY;
        }
        if self.budget {
            flags |= AllocationCreateFlags::WITHIN_BUDGET;
        }
        if request.map {
            flags |= AllocationCreateFlags::MAPPED
                | if request
                    .required
                    .contains(vk::MemoryPropertyFlags::HOST_CACHED)
                    || request
                        .preferred
                        .contains(vk::MemoryPropertyFlags::HOST_CACHED)
                {
                    AllocationCreateFlags::HOST_ACCESS_RANDOM
                } else {
                    AllocationCreateFlags::HOST_ACCESS_SEQUENTIAL_WRITE
                };
        }
        AllocationCreateInfo {
            flags,
            usage: MemoryUsage::Unknown,
            required_flags: request.required,
            preferred_flags: request.preferred,
            memory_type_bits: request.memory_type_bits,
            ..AllocationCreateInfo::default()
        }
    }

    fn finish(&self, inner: Arc<Inner>, allocation: vk_mem::Allocation) -> GpuAllocation {
        let info = inner.allocator.get_allocation_info2(&allocation);
        let base = info.allocation_info;
        let flags = self.props.memory_types[base.memory_type as usize].property_flags;
        GpuAllocation {
            inner,
            allocation,
            memory: base.device_memory,
            offset: base.offset,
            size: base.size,
            memory_type: base.memory_type,
            block_bytes: info.block_size,
            flags,
            mapped: std::ptr::NonNull::new(base.mapped_data as *mut u8)
                .map(|pointer| pointer.as_ptr() as usize),
        }
    }

    /// Coherent system-memory types, excluding device-local and device-coherent heaps.
    /// Zero means no such type; callers then leave the mask unrestricted.
    pub(in crate::gpu) fn coherent_system_bits(&self) -> u32 {
        self.coherent_system_bits
    }

    /// # Safety
    /// `buffer` must be live and belong to this allocator's logical device.
    pub unsafe fn allocate_buffer(
        &self,
        buffer: vk::Buffer,
        request: Request,
    ) -> Result<GpuAllocation, vk::Result> {
        let create = self.place(request);
        let inner = self.inner()?;
        let allocation = unsafe { inner.allocator.allocate_memory_for_buffer(buffer, &create) }?;
        Ok(self.finish(inner, allocation))
    }

    /// # Safety
    /// `image` must be live and belong to this allocator's logical device.
    pub unsafe fn allocate_image(
        &self,
        image: vk::Image,
        request: Request,
    ) -> Result<GpuAllocation, vk::Result> {
        let create = self.place(request);
        let inner = self.inner()?;
        let allocation = unsafe { inner.allocator.allocate_memory_for_image(image, &create) }?;
        Ok(self.finish(inner, allocation))
    }

    pub(in crate::gpu) fn bind_local_image(
        &self,
        image: vk::Image,
    ) -> Result<GpuAllocation, vk::Result> {
        let lease = unsafe {
            self.allocate_image(
                image,
                Request {
                    required: vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    preferred: vk::MemoryPropertyFlags::empty(),
                    memory_type_bits: 0,
                    dedicated: false,
                    map: false,
                },
            )
        }?;
        unsafe { lease.bind_image(image) }?;
        Ok(lease)
    }

    pub(in crate::gpu) fn allocate_linear(
        &self,
        requirements: vk::MemoryRequirements,
        request: Request,
    ) -> Result<GpuAllocation, vk::Result> {
        let create = self.place(request);
        let inner = self.inner()?;
        let allocation = unsafe { inner.allocator.allocate_memory(&requirements, &create) }?;
        Ok(self.finish(inner, allocation))
    }
}

fn coherent_system_bits(props: &vk::PhysicalDeviceMemoryProperties) -> u32 {
    let mut bits = 0u32;
    for index in 0..props.memory_type_count {
        let kind = props.memory_types[index as usize];
        let heap = props.memory_heaps[kind.heap_index as usize];
        if kind.property_flags.contains(
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        ) && !kind.property_flags.intersects(
            vk::MemoryPropertyFlags::PROTECTED | vk::MemoryPropertyFlags::DEVICE_COHERENT_AMD,
        ) && !heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
        {
            bits |= 1 << index;
        }
    }
    bits
}

pub(in crate::gpu) fn allocation_error(result: vk::Result) -> Error {
    match result {
        vk::Result::ERROR_FEATURE_NOT_PRESENT => Error::Unsupported,
        vk::Result::ERROR_DEVICE_LOST => Error::DeviceLost,
        _ => {
            eprintln!("vk memory: {result:?}");
            super::buffer::accounting::report("memory-allocation-error");
            Error::Memory
        }
    }
}
