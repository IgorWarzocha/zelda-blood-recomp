//! Buffers and host readback.

use ash::vk;

use super::memory;
use crate::error::Error;
pub(super) mod accounting;
mod address;
pub(super) mod address_ledger;
mod mapping;
pub(super) mod snapshot_arena;
mod snapshot_slice;
pub(super) mod sparse;

pub(super) struct Buffer {
    pub(super) identity: super::resource_identity::Identity,
    pub(in crate::gpu) recorded_use: Option<(u64, u64, u64)>,
    pub(super) buffer: vk::Buffer,
    device_address: std::sync::OnceLock<vk::DeviceAddress>,
    pub(super) memory: vk::DeviceMemory,
    pub(super) size: vk::DeviceSize,
    pub(super) capacity: vk::DeviceSize,
    pub(super) allocation_size: vk::DeviceSize,
    host_access: bool,
    // Mapped slabs and readback allocations retain their mappings through pool
    // reuse. Imported guest pages keep PinnedHostRange's watched access.
    host_mapping: Option<usize>,
    snapshot: bool,
    cached_copy_source: bool,
    // Explicit destruction alone releases snapshot/upload leases. Failed-idle
    // Buffer drops retain the page just as they retain dedicated allocations.
    shared_snapshot: std::mem::ManuallyDrop<Option<snapshot_arena::Lease>>,
    // Released only after destroy has freed both Vulkan handles.
    imported: Option<::memory::PinnedHostRange>,
    pub(super) sparse: Option<sparse::Pages>,
    pub(super) accounting: accounting::Allocation,
}

impl Buffer {
    pub(super) fn device_local(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        Self::create(
            device,
            props,
            size,
            usage,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )
    }

    pub(super) fn upload_staging(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: vk::DeviceSize,
    ) -> Result<Self, Error> {
        let mut buffer = Self::create(
            device,
            props,
            size,
            vk::BufferUsageFlags::TRANSFER_SRC,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )?;
        match unsafe { device.map_memory(buffer.memory, 0, size, vk::MemoryMapFlags::empty()) } {
            Ok(pointer) => buffer.host_mapping = Some(pointer as usize),
            Err(_) => {
                buffer.destroy(device);
                return Err(Error::Memory);
            }
        }
        Ok(buffer)
    }

    pub(super) fn snapshot(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        let mut buffer = Self::create(
            device,
            props,
            size,
            usage,
            vk::MemoryPropertyFlags::DEVICE_LOCAL
                | vk::MemoryPropertyFlags::HOST_VISIBLE
                | vk::MemoryPropertyFlags::HOST_COHERENT,
        )?;
        match unsafe { device.map_memory(buffer.memory, 0, size, vk::MemoryMapFlags::empty()) } {
            Ok(pointer) => buffer.host_mapping = Some(pointer as usize),
            Err(_) => {
                buffer.destroy(device);
                return Err(Error::Memory);
            }
        }
        buffer.snapshot = true;
        Ok(buffer)
    }

    pub(super) fn create(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
        flags: vk::MemoryPropertyFlags,
    ) -> Result<Self, Error> {
        Self::create_preferred(
            device,
            props,
            size,
            usage,
            flags,
            vk::MemoryPropertyFlags::empty(),
        )
    }

    pub(super) fn readback(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: vk::DeviceSize,
    ) -> Result<Self, Error> {
        let mut buffer = Self::create_preferred(
            device,
            props,
            size,
            vk::BufferUsageFlags::TRANSFER_DST,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            vk::MemoryPropertyFlags::HOST_CACHED,
        )?;
        match unsafe { device.map_memory(buffer.memory, 0, size, vk::MemoryMapFlags::empty()) } {
            Ok(pointer) => buffer.host_mapping = Some(pointer as usize),
            Err(_) => {
                buffer.destroy(device);
                return Err(Error::Memory);
            }
        }
        Ok(buffer)
    }

    fn create_preferred(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
        flags: vk::MemoryPropertyFlags,
        preferred: vk::MemoryPropertyFlags,
    ) -> Result<Self, Error> {
        Self::create_buffer(device, props, size, usage, flags, preferred, None)
    }

    pub(super) fn generated_scratch(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: vk::DeviceSize,
        memory_types: u32,
    ) -> Result<Self, Error> {
        Self::create_buffer(
            device,
            props,
            size,
            vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            vk::MemoryPropertyFlags::empty(),
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            Some(memory_types),
        )
    }

    fn create_buffer(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
        flags: vk::MemoryPropertyFlags,
        preferred: vk::MemoryPropertyFlags,
        preprocess_memory_types: Option<u32>,
    ) -> Result<Self, Error> {
        let mut info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let mut usage2 = vk::BufferUsageFlags2CreateInfoKHR::default().usage(
            vk::BufferUsageFlags2KHR::from_raw(u64::from(usage.as_raw()))
                | super::generated_commands::PREPROCESS_USAGE,
        );
        if preprocess_memory_types.is_some() {
            info = info.push_next(&mut usage2);
        }
        let buffer = unsafe { device.create_buffer(&info, None) }.map_err(buffer_err)?;
        let mut requirements = unsafe { device.get_buffer_memory_requirements(buffer) };
        if let Some(allowed) = preprocess_memory_types {
            requirements.memory_type_bits &= allowed;
        }
        let memory = match memory::allocate_preferred(
            device,
            props,
            requirements,
            flags,
            preferred,
            "buffer",
            usage.contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS),
        ) {
            Ok(memory) => memory,
            Err(err) => {
                unsafe { device.destroy_buffer(buffer, None) };
                return Err(err);
            }
        };
        if let Err(result) = unsafe { device.bind_buffer_memory(buffer, memory, 0) } {
            unsafe {
                device.free_memory(memory, None);
                device.destroy_buffer(buffer, None);
            }
            eprintln!("vk bind buffer: {result:?}");
            return Err(Error::Memory);
        }
        Ok(Self {
            identity: super::resource_identity::Identity::new(),
            recorded_use: None,
            buffer,
            device_address: std::sync::OnceLock::new(),
            memory,
            size,
            capacity: size,
            allocation_size: requirements.size,
            host_access: flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE),
            host_mapping: None,
            snapshot: false,
            cached_copy_source: false,
            shared_snapshot: std::mem::ManuallyDrop::new(None),
            imported: None,
            sparse: None,
            accounting: accounting::Allocation::new(
                accounting::role(usage, flags),
                requirements.size,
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
            size,
            capacity: size,
            allocation_size: size,
            host_access: true,
            host_mapping: None,
            snapshot: false,
            cached_copy_source: false,
            shared_snapshot: std::mem::ManuallyDrop::new(None),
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
        if self.shared_snapshot.is_some() {
            unsafe {
                device.destroy_buffer(self.buffer, None);
                std::mem::ManuallyDrop::drop(&mut self.shared_snapshot);
            }
            self.accounting.release();
            return;
        }
        unsafe {
            if self.host_mapping.is_some() {
                device.unmap_memory(self.memory);
            }
            device.destroy_buffer(self.buffer, None);
            if let Some(pages) = self.sparse.take() {
                pages.destroy(device);
            } else {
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
