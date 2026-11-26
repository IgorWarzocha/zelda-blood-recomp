//! Host-visible buffers. VMA suballocates their device memory; these helpers
//! only choose the memory class. The completed-buffer bins reuse the result.
use super::*;

impl Buffer {
    pub(in crate::gpu) fn snapshot_in(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        Self::snapshot(allocator, device, size, usage)
    }

    pub(in crate::gpu) fn upload_staging_in(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: u64,
    ) -> Result<Self, Error> {
        let bits = allocator.coherent_system_bits();
        Self::create_preferred(
            allocator,
            device,
            size,
            vk::BufferUsageFlags::TRANSFER_SRC,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            vk::MemoryPropertyFlags::empty(),
            bits,
        )
    }

    pub(in crate::gpu) fn cached_copy_source_in(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: u64,
    ) -> Result<Self, Error> {
        let cached = vk::MemoryPropertyFlags::HOST_VISIBLE
            | vk::MemoryPropertyFlags::HOST_COHERENT
            | vk::MemoryPropertyFlags::HOST_CACHED;
        if !allocator.has_flags(cached) {
            return Err(Error::Unsupported);
        }
        let mut buffer = Self::create_preferred(
            allocator,
            device,
            size,
            vk::BufferUsageFlags::TRANSFER_SRC,
            cached,
            vk::MemoryPropertyFlags::empty(),
            0,
        )?;
        buffer.cached_copy_source = true;
        Ok(buffer)
    }

    pub(in crate::gpu) fn descriptor_heap_in(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        Self::snapshot(allocator, device, size, usage)
    }

    pub(in crate::gpu) fn readback_in(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: u64,
    ) -> Result<Self, Error> {
        Self::readback(allocator, device, size)
    }
}
