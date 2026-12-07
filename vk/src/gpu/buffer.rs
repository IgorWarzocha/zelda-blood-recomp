//! Buffers and host staging.

use ash::vk;
use std::mem::ManuallyDrop;

use super::memory;
use crate::error::Error;

pub(super) struct Buffer {
    pub(super) buffer: vk::Buffer,
    device_address: std::sync::OnceLock<vk::DeviceAddress>,
    pub(super) memory: vk::DeviceMemory,
    /// Only explicit destruction after the last use may return this lease.
    owner: ManuallyDrop<Option<memory::GpuAllocation>>,
    pub(super) size: vk::DeviceSize,
    pub(super) capacity: vk::DeviceSize,
    pub(super) allocation_size: vk::DeviceSize,
    host_access: bool,
    host_mapping: Option<usize>,
}

impl Buffer {
    pub(in crate::gpu) fn device_address(&self, device: &ash::Device) -> vk::DeviceAddress {
        *self.device_address.get_or_init(|| unsafe {
            device.get_buffer_device_address(
                &vk::BufferDeviceAddressInfo::default().buffer(self.buffer),
            )
        })
    }

    pub(super) fn device_local(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        Self::create(
            allocator,
            device,
            size,
            usage,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )
    }

    pub(super) fn upload_staging(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: vk::DeviceSize,
    ) -> Result<Self, Error> {
        Self::create_preferred(
            allocator,
            device,
            size,
            vk::BufferUsageFlags::TRANSFER_SRC,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            vk::MemoryPropertyFlags::empty(),
            allocator.coherent_system_bits(),
        )
    }

    pub(super) fn create(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
        flags: vk::MemoryPropertyFlags,
    ) -> Result<Self, Error> {
        Self::create_preferred(
            allocator,
            device,
            size,
            usage,
            flags,
            vk::MemoryPropertyFlags::empty(),
            0,
        )
    }

    fn create_preferred(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
        flags: vk::MemoryPropertyFlags,
        preferred: vk::MemoryPropertyFlags,
        preferred_type_bits: u32,
    ) -> Result<Self, Error> {
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { device.create_buffer(&info, None) }.map_err(buffer_err)?;
        let map = flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE);
        let allocate = |memory_type_bits| unsafe {
            allocator.allocate_buffer(
                buffer,
                memory::Request {
                    required: flags,
                    preferred,
                    memory_type_bits,
                    dedicated: false,
                    map,
                },
            )
        };
        let gpu = match allocate(preferred_type_bits).or_else(|error| {
            if error == vk::Result::ERROR_FEATURE_NOT_PRESENT && preferred_type_bits != 0 {
                allocate(0)
            } else {
                Err(error)
            }
        }) {
            Ok(memory) => memory,
            Err(err) => {
                unsafe { device.destroy_buffer(buffer, None) };
                return Err(memory::allocation_error(err));
            }
        };
        if map && gpu.mapped.is_none() {
            drop(gpu);
            unsafe { device.destroy_buffer(buffer, None) };
            return Err(Error::Memory);
        }
        if let Err(result) = unsafe { gpu.bind_buffer(buffer) } {
            drop(gpu);
            unsafe { device.destroy_buffer(buffer, None) };
            return Err(memory::allocation_error(result));
        }
        let host_mapping = gpu.mapped;
        let memory = gpu.memory;
        let allocation_size = gpu.size;
        Ok(Self {
            buffer,
            device_address: std::sync::OnceLock::new(),
            memory,
            owner: ManuallyDrop::new(Some(gpu)),
            size,
            capacity: size,
            allocation_size,
            host_access: flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE),
            host_mapping,
        })
    }

    pub(in crate::gpu) fn upload(&self, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        if !self.host_access {
            return Err(Error::Memory);
        }
        if offset
            .checked_add(bytes.len() as u64)
            .is_none_or(|end| end > self.size)
        {
            return Err(Error::Memory);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        let pointer = self.host_mapping.ok_or(Error::Memory)?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                (pointer as *mut u8).add(offset as usize),
                bytes.len(),
            )
        };
        Ok(())
    }

    pub(super) fn destroy(mut self, device: &ash::Device) {
        unsafe {
            if self.buffer != vk::Buffer::null() {
                device.destroy_buffer(self.buffer, None);
            }
            if let Some(owner) = self.owner.take() {
                drop(owner);
            } else if self.memory != vk::DeviceMemory::null() {
                device.free_memory(self.memory, None);
            }
        }
    }
}

fn buffer_err(result: vk::Result) -> Error {
    eprintln!("vk buffer: {result:?}");
    Error::Memory
}

/// Create a `vk::Buffer` declared compatible with `VK_EXT_external_memory_dma_buf`.
pub(in crate::gpu) fn create_host_import_buffer(
    device: &ash::Device,
    size: vk::DeviceSize,
    usage: vk::BufferUsageFlags,
) -> Result<vk::Buffer, vk::Result> {
    let mut external = vk::ExternalMemoryBufferCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let info = vk::BufferCreateInfo::default()
        .size(size)
        .usage(usage)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .push_next(&mut external);
    unsafe { device.create_buffer(&info, None) }
}

/// Create a sparse `vk::Buffer` declared compatible with `VK_EXT_external_memory_dma_buf`.
pub(in crate::gpu) fn create_sparse_host_import_buffer(
    device: &ash::Device,
    size: vk::DeviceSize,
    usage: vk::BufferUsageFlags,
) -> Result<vk::Buffer, vk::Result> {
    let mut external = vk::ExternalMemoryBufferCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let info = vk::BufferCreateInfo::default()
        .flags(
            vk::BufferCreateFlags::SPARSE_BINDING
                | vk::BufferCreateFlags::SPARSE_RESIDENCY
                | vk::BufferCreateFlags::SPARSE_ALIASED,
        )
        .size(size)
        .usage(usage)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .push_next(&mut external);
    unsafe { device.create_buffer(&info, None) }
}
