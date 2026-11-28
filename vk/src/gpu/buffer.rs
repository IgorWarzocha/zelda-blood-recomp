//! Buffers and host readback.

use ash::vk;
use std::mem::ManuallyDrop;

use super::memory;
use crate::error::Error;
pub(super) mod accounting;
pub(super) mod address_ledger;
mod mapping;
pub(super) mod sparse;

pub(super) struct Buffer {
    pub(super) identity: super::resource_identity::Identity,
    pub(in crate::gpu) recorded_use: Option<(u64, u64, u64)>,
    pub(super) buffer: vk::Buffer,
    device_address: std::sync::OnceLock<vk::DeviceAddress>,
    pub(super) memory: vk::DeviceMemory,
    memory_offset: u64,
    /// Only explicit destruction after the last use may return this lease.
    owner: ManuallyDrop<Option<memory::GpuAllocation>>,
    pub(super) size: vk::DeviceSize,
    pub(super) capacity: vk::DeviceSize,
    pub(super) allocation_size: vk::DeviceSize,
    host_access: bool,
    // Persistent VMA maps stay for the buffer's pool reuse. Imported guest
    // pages keep PinnedHostRange's watched access and are not mapped here.
    host_mapping: Option<usize>,
    snapshot: bool,
    cached_copy_source: bool,
    // Released only after destroy has freed both Vulkan handles.
    imported: Option<::memory::PinnedHostRange>,
    pub(super) sparse: Option<sparse::Pages>,
    pub(super) accounting: accounting::Allocation,
}

impl Buffer {
    /// Query only on existing address-capable routes. This retains immutable
    /// handle metadata, never current bounds, sparse residency or completion.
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

    pub(super) fn snapshot(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        let mut buffer = Self::create(
            allocator,
            device,
            size,
            usage,
            vk::MemoryPropertyFlags::DEVICE_LOCAL
                | vk::MemoryPropertyFlags::HOST_VISIBLE
                | vk::MemoryPropertyFlags::HOST_COHERENT,
        )?;
        buffer.snapshot = true;
        Ok(buffer)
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

    pub(super) fn readback(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: vk::DeviceSize,
    ) -> Result<Self, Error> {
        Self::create_preferred(
            allocator,
            device,
            size,
            vk::BufferUsageFlags::TRANSFER_DST,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            vk::MemoryPropertyFlags::HOST_CACHED,
            0,
        )
    }

    pub(super) fn cached_copy_source(
        allocator: &memory::DeviceAllocator,
        device: &ash::Device,
        size: u64,
    ) -> Result<Self, Error> {
        let flags = vk::MemoryPropertyFlags::HOST_VISIBLE
            | vk::MemoryPropertyFlags::HOST_COHERENT
            | vk::MemoryPropertyFlags::HOST_CACHED;
        let mut buffer = Self::create(
            allocator,
            device,
            size,
            vk::BufferUsageFlags::TRANSFER_SRC,
            flags,
        )?;
        buffer.cached_copy_source = true;
        Ok(buffer)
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
        let memory_offset = gpu.offset;
        let allocation_size = gpu.size;
        Ok(Self {
            identity: super::resource_identity::Identity::new(),
            recorded_use: None,
            buffer,
            device_address: std::sync::OnceLock::new(),
            memory,
            memory_offset,
            owner: ManuallyDrop::new(Some(gpu)),
            size,
            capacity: size,
            allocation_size,
            host_access: flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE),
            host_mapping,
            snapshot: false,
            cached_copy_source: false,
            imported: None,
            sparse: None,
            accounting: accounting::Allocation::new(
                accounting::role(usage, flags),
                allocation_size,
            ),
        }
        .track_address(device, usage))
    }

    pub(super) fn import_host(
        device: &ash::Device,
        host: &ash::ext::external_memory_host::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        alignment: u64,
        range: ::memory::PinnedHostRange,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        let address = range.address();
        let size = range.size();
        if !alignment.is_power_of_two()
            || address == 0
            || size == 0
            || address % alignment != 0
            || size % alignment != 0
            || address
                .checked_add(size)
                .and_then(|end| usize::try_from(end).ok())
                .is_none()
        {
            eprintln!(
                "vk host import: invalid span address={address:#x} size={size:#x} alignment={alignment:#x}"
            );
            return Err(Error::Memory);
        }
        let pointer = address as usize as *mut std::ffi::c_void;
        let handle = vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT;
        let mut host_props = vk::MemoryHostPointerPropertiesEXT::default();
        // The non-cloneable token owns these writable host pages until Vulkan is done.
        let result = unsafe {
            (host.fp().get_memory_host_pointer_properties_ext)(
                host.device(),
                handle,
                pointer,
                &mut host_props,
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(import_err("vkGetMemoryHostPointerPropertiesEXT", result));
        }
        let mut external = vk::ExternalMemoryBufferCreateInfo::default().handle_types(handle);
        let info = vk::BufferCreateInfo::default()
            .push_next(&mut external)
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { device.create_buffer(&info, None) }
            .map_err(|result| import_err("vkCreateBuffer", result))?;
        let requirements = unsafe { device.get_buffer_memory_requirements(buffer) };
        let bits = requirements.memory_type_bits & host_props.memory_type_bits;
        let flags = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let index = (0..props.memory_type_count.min(32)).find(|&index| {
            bits & (1u32 << index) != 0
                && props.memory_types[index as usize]
                    .property_flags
                    .contains(flags)
        });
        let Some(index) = index.filter(|_| requirements.size <= size) else {
            eprintln!(
                "vk host import: incompatible memory buffer_bits={:#x} host_bits={:#x} required={:#x} pinned={size:#x}",
                requirements.memory_type_bits, host_props.memory_type_bits, requirements.size
            );
            unsafe { device.destroy_buffer(buffer, None) };
            return Err(Error::Memory);
        };
        let mut import = vk::ImportMemoryHostPointerInfoEXT::default()
            .handle_type(handle)
            .host_pointer(pointer);
        let mut address_flags =
            vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut allocation = vk::MemoryAllocateInfo::default()
            .push_next(&mut import)
            .allocation_size(size)
            .memory_type_index(index);
        if usage.contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS) {
            allocation = allocation.push_next(&mut address_flags);
        }
        let memory = match unsafe { device.allocate_memory(&allocation, None) } {
            Ok(memory) => memory,
            Err(result) => {
                unsafe { device.destroy_buffer(buffer, None) };
                return Err(import_err("vkAllocateMemory", result));
            }
        };
        if let Err(result) = unsafe { device.bind_buffer_memory(buffer, memory, 0) } {
            unsafe {
                device.destroy_buffer(buffer, None);
                device.free_memory(memory, None);
            }
            return Err(import_err("vkBindBufferMemory", result));
        }
        static IMPORT_METADATA: std::sync::Once = std::sync::Once::new();
        IMPORT_METADATA.call_once(|| eprintln!(
            "vk host import: first size={size:#x} alignment={alignment:#x} memory_type={index} flags={:?}",
            props.memory_types[index as usize].property_flags
        ));
        Ok(Self {
            identity: super::resource_identity::Identity::new(),
            recorded_use: None,
            buffer,
            device_address: std::sync::OnceLock::new(),
            memory,
            memory_offset: 0,
            // vk-mem 0.5 cannot attach ImportMemoryHostPointerInfoEXT.
            owner: ManuallyDrop::new(None),
            size,
            capacity: size,
            allocation_size: size,
            host_access: true,
            host_mapping: None,
            snapshot: false,
            cached_copy_source: false,
            imported: Some(range),
            sparse: None,
            accounting: accounting::Allocation::new(accounting::Role::Imported, size),
        }
        .track_address(device, usage))
    }

    pub(super) fn is_imported(&self) -> bool {
        self.imported.is_some()
    }

    pub(super) fn is_snapshot(&self) -> bool {
        self.snapshot
    }

    pub(super) fn is_cached_copy_source(&self) -> bool {
        self.cached_copy_source
    }

    pub(super) fn is_sparse(&self) -> bool {
        self.sparse.is_some()
    }

    pub(super) fn destroy(mut self, device: &ash::Device) {
        address_ledger::state(self.identity, "destroyed");
        unsafe {
            if self.buffer != vk::Buffer::null() {
                device.destroy_buffer(self.buffer, None);
            }
            if let Some(pages) = self.sparse.take() {
                pages.destroy();
            } else if let Some(owner) = self.owner.take() {
                drop(owner);
            } else if self.memory != vk::DeviceMemory::null() {
                device.free_memory(self.memory, None);
            }
        }
        self.accounting.release();
    }
}

fn buffer_err(result: vk::Result) -> Error {
    eprintln!("vk buffer: {result:?}");
    Error::Memory
}

fn import_err(operation: &str, result: vk::Result) -> Error {
    eprintln!("vk host import {operation}: {result:?}");
    Error::Memory
}
