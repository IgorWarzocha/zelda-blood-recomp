//! Buffers and host readback.

use ash::vk;

use super::memory;
use crate::error::Error;
pub(super) mod sparse;

pub(super) struct Buffer {
    pub(super) buffer: vk::Buffer,
    pub(super) memory: vk::DeviceMemory,
    pub(super) size: vk::DeviceSize,
    pub(super) capacity: vk::DeviceSize,
    pub(super) allocation_size: vk::DeviceSize,
    host_access: bool,
    // Private snapshots and readback allocations retain their mappings through
    // pool reuse. Imported guest pages keep PinnedHostRange's watched access.
    host_mapping: Option<usize>,
    snapshot: bool,
    // Released only after destroy has freed both Vulkan handles.
    imported: Option<::memory::PinnedHostRange>,
    pub(super) sparse: Option<sparse::Pages>,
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
        Self::create(
            device,
            props,
            size,
            vk::BufferUsageFlags::TRANSFER_SRC,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        )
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
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { device.create_buffer(&info, None) }.map_err(buffer_err)?;
        let requirements = unsafe { device.get_buffer_memory_requirements(buffer) };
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
            buffer,
            memory,
            size,
            capacity: size,
            allocation_size: requirements.size,
            host_access: flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE),
            host_mapping: None,
            snapshot: false,
            imported: None,
            sparse: None,
        })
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
            buffer,
            memory,
            size,
            capacity: size,
            allocation_size: size,
            host_access: true,
            host_mapping: None,
            snapshot: false,
            imported: Some(range),
            sparse: None,
        })
    }

    pub(super) fn bytes(&self, device: &ash::Device) -> Result<Vec<u8>, Error> {
        self.bytes_range(device, 0, self.size)
    }

    pub(super) fn bytes_range(
        &self,
        device: &ash::Device,
        offset: u64,
        size: u64,
    ) -> Result<Vec<u8>, Error> {
        if let Some(range) = &self.imported {
            self.checked_range(offset, size)?;
            return range.read(offset, size).map_err(|error| {
                eprintln!("vk host import read: {error:?}");
                Error::Memory
            });
        }
        self.with_mapped_bytes_range(device, offset, size, |bytes| bytes.to_vec())
    }

    fn checked_range(&self, offset: u64, size: u64) -> Result<std::ops::Range<usize>, Error> {
        if !self.host_access {
            return Err(Error::Memory);
        }
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= self.size)
            .ok_or(Error::Memory)?;
        let start = usize::try_from(offset).map_err(|_| Error::Memory)?;
        let end = usize::try_from(end).map_err(|_| Error::Memory)?;
        if end - start > isize::MAX as usize {
            return Err(Error::Memory);
        }
        Ok(start..end)
    }

    /// Caller owns exclusive mapping access and has proved GPU completion.
    /// Imported guest memory must retain its watched-access path, not a slice.
    pub(super) fn with_mapped_bytes_range<R>(
        &self,
        device: &ash::Device,
        offset: u64,
        size: u64,
        read: impl FnOnce(&[u8]) -> R,
    ) -> Result<R, Error> {
        let range = self.checked_range(offset, size)?;
        if self.imported.is_some() {
            return Err(Error::Memory);
        }
        if range.is_empty() {
            return Ok(read(&[]));
        }
        if let Some(pointer) = self.host_mapping {
            let bytes = unsafe {
                std::slice::from_raw_parts((pointer as *const u8).add(range.start), range.len())
            };
            return Ok(read(bytes));
        }
        let pointer =
            unsafe { device.map_memory(self.memory, 0, self.size, vk::MemoryMapFlags::empty()) }
                .map_err(|_| Error::Memory)?;
        struct Mapping<'a> {
            device: &'a ash::Device,
            memory: vk::DeviceMemory,
        }
        impl Drop for Mapping<'_> {
            fn drop(&mut self) {
                unsafe { self.device.unmap_memory(self.memory) };
            }
        }
        let _mapping = Mapping {
            device,
            memory: self.memory,
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(pointer.cast::<u8>().add(range.start), range.len())
        };
        Ok(read(bytes))
    }

    pub(super) fn upload(
        &self,
        device: &ash::Device,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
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
        if let Some(range) = &self.imported {
            return range.write(offset, bytes).map_err(|error| {
                eprintln!("vk host import write: {error:?}");
                Error::Memory
            });
        }
        if let Some(pointer) = self.host_mapping {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    (pointer as *mut u8).add(offset as usize),
                    bytes.len(),
                )
            };
            return Ok(());
        }
        let pointer =
            unsafe { device.map_memory(self.memory, 0, self.size, vk::MemoryMapFlags::empty()) }
                .map_err(|_| Error::Memory)?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                pointer.cast::<u8>().add(offset as usize),
                bytes.len(),
            )
        };
        unsafe { device.unmap_memory(self.memory) };
        Ok(())
    }

    pub(super) fn is_imported(&self) -> bool {
        self.imported.is_some()
    }

    pub(super) fn is_snapshot(&self) -> bool {
        self.snapshot
    }

    pub(super) fn is_sparse(&self) -> bool {
        self.sparse.is_some()
    }

    pub(super) fn destroy(mut self, device: &ash::Device) {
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
