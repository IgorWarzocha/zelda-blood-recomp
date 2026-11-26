//! Device memory through AMD VMA (vk-mem 0.5, VulkanMemoryAllocator 3.3).
//!
//! `VirtualBlock` only carves CPU offsets. It is not thread-safe, and it does
//! not choose a memory type, honour `VK_EXT_memory_budget`, or call
//! `vkAllocateMemory`. A second range allocator on top of VMA would repeat
//! that work. Completed buffer bins stay above this owner so a reuse hit
//! does not allocate.
//!
//! Host maps stay `HOST_COHERENT`. Noncoherent flush and invalidate remain
//! the caller's contract; this path does not select a noncoherent type.
//! vk-mem 0.5 cannot attach a per-allocation `VkMemoryAllocateInfo` pNext, so
//! DMA-BUF and host-pointer imports stay direct `vkAllocateMemory`.

use ash::vk::{self, Handle};
use std::{
    cell::UnsafeCell,
    collections::HashMap,
    mem::ManuallyDrop,
    sync::{Arc, Mutex, OnceLock, Weak},
};
use vk_mem::{Alloc, AllocationCreateFlags, AllocationCreateInfo, MemoryUsage};

use crate::error::Error;

/// One Vulkan memory block. Leases on that block share this identity so a
/// cache charges the block once. `pin` keeps the device alive until the last
/// lease drops, the same loan the previous block owner held.
pub struct BlockLive {
    pub bytes: u64,
    pin: OnceLock<Box<dyn Send + Sync>>,
}

impl BlockLive {
    pub fn new(bytes: u64) -> Self {
        Self {
            bytes,
            pin: OnceLock::new(),
        }
    }

    pub fn pin_with(&self, keeper: impl FnOnce() -> Box<dyn Send + Sync>) {
        if self.pin.get().is_none() {
            let _ = self.pin.set(keeper());
        }
    }
}

struct Inner {
    allocator: vk_mem::Allocator,
    blocks: Mutex<HashMap<u64, Weak<BlockLive>>>,
    budget: bool,
}

pub struct DeviceAllocator {
    // Shutdown drops this arc before vkDestroyDevice. Allocation only reads it.
    // The write happens after device_wait_idle, on the owner that destroys the device.
    inner: UnsafeCell<ManuallyDrop<Arc<Inner>>>,
}

unsafe impl Send for DeviceAllocator {}
unsafe impl Sync for DeviceAllocator {}

pub struct GpuAllocation {
    inner: Arc<Inner>,
    allocation: vk_mem::Allocation,
    pub memory: vk::DeviceMemory,
    pub offset: u64,
    pub size: u64,
    pub memory_type: u32,
    pub block_bytes: u64,
    pub flags: vk::MemoryPropertyFlags,
    pub mapped: Option<usize>,
    witness: Arc<BlockLive>,
}

impl GpuAllocation {
    pub fn witness(&self) -> &Arc<BlockLive> {
        &self.witness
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
        Ok(Self {
            inner: UnsafeCell::new(ManuallyDrop::new(Arc::new(Inner {
                allocator,
                blocks: Mutex::new(HashMap::new()),
                budget,
            }))),
        })
    }

    fn inner(&self) -> &Arc<Inner> {
        unsafe { &**self.inner.get() }
    }

    /// # Safety
    /// Call once, after every `GpuAllocation` on this device has been dropped,
    /// and before `vkDestroyDevice`.
    pub(in crate::gpu) unsafe fn shutdown(&self) {
        unsafe { ManuallyDrop::drop(&mut *self.inner.get()) };
    }

    fn place(&self, request: Request) -> AllocationCreateInfo {
        let mut flags = AllocationCreateFlags::empty();
        if request.dedicated {
            flags |= AllocationCreateFlags::DEDICATED_MEMORY;
        }
        if self.inner().budget {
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

    fn finish(&self, allocation: vk_mem::Allocation) -> Result<GpuAllocation, vk::Result> {
        let info = self.inner().allocator.get_allocation_info2(&allocation);
        let base = info.allocation_info;
        let props = unsafe { self.inner().allocator.get_memory_properties() };
        let flags = props.memory_types[base.memory_type as usize].property_flags;
        let id = base.device_memory.as_raw();
        let mut blocks = self
            .inner()
            .blocks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if blocks.len() > 32 {
            blocks.retain(|_, weak| weak.strong_count() != 0);
        }
        let witness = match blocks.get(&id).and_then(Weak::upgrade) {
            Some(live) => live,
            None => {
                let live = Arc::new(BlockLive {
                    bytes: info.block_size,
                    pin: OnceLock::new(),
                });
                blocks.insert(id, Arc::downgrade(&live));
                live
            }
        };
        drop(blocks);
        Ok(GpuAllocation {
            inner: Arc::clone(self.inner()),
            allocation,
            memory: base.device_memory,
            offset: base.offset,
            size: base.size,
            memory_type: base.memory_type,
            block_bytes: info.block_size,
            flags,
            mapped: std::ptr::NonNull::new(base.mapped_data as *mut u8)
                .map(|pointer| pointer.as_ptr() as usize),
            witness,
        })
    }

    pub(in crate::gpu) fn has_flags(&self, flags: vk::MemoryPropertyFlags) -> bool {
        let props = unsafe { self.inner().allocator.get_memory_properties() };
        (0..props.memory_type_count).any(|index| {
            props.memory_types[index as usize]
                .property_flags
                .contains(flags)
        })
    }

    /// Coherent system-memory types, excluding device-local and device-coherent heaps.
    /// Zero means no such type; callers then leave the mask unrestricted.
    pub(in crate::gpu) fn coherent_system_bits(&self) -> u32 {
        let props = unsafe { self.inner().allocator.get_memory_properties() };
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

    pub fn allocate_buffer(
        &self,
        buffer: vk::Buffer,
        request: Request,
    ) -> Result<GpuAllocation, vk::Result> {
        let create = self.place(request);
        let allocation = unsafe {
            self.inner()
                .allocator
                .allocate_memory_for_buffer(buffer, &create)
        }?;
        self.finish(allocation)
    }

    pub fn allocate_image(
        &self,
        image: vk::Image,
        request: Request,
    ) -> Result<GpuAllocation, vk::Result> {
        let create = self.place(request);
        let allocation = unsafe {
            self.inner()
                .allocator
                .allocate_memory_for_image(image, &create)
        }?;
        self.finish(allocation)
    }

    pub fn allocate_linear(
        &self,
        requirements: vk::MemoryRequirements,
        request: Request,
    ) -> Result<GpuAllocation, vk::Result> {
        let create = self.place(request);
        let allocation = unsafe {
            self.inner()
                .allocator
                .allocate_memory(&requirements, &create)
        }?;
        self.finish(allocation)
    }
}

#[derive(Clone, Copy, Debug)]
pub(in crate::gpu) enum AllocationFailure {
    Vulkan(vk::Result),
}

impl From<AllocationFailure> for Error {
    fn from(failure: AllocationFailure) -> Self {
        match failure {
            AllocationFailure::Vulkan(result) => {
                eprintln!("vk allocate: {result:?}");
                super::buffer::accounting::report("memory-allocation-error");
                Error::Memory
            }
        }
    }
}
