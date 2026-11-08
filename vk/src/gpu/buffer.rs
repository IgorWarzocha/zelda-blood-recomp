//! Buffers and host readback.

use ash::vk;

use super::memory;
use crate::error::Error;

pub(super) struct Buffer {
    pub(super) buffer: vk::Buffer,
    pub(super) memory: vk::DeviceMemory,
    pub(super) size: vk::DeviceSize,
}

impl Buffer {
    pub(super) fn create(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
        flags: vk::MemoryPropertyFlags,
    ) -> Result<Self, Error> {
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { device.create_buffer(&info, None) }.map_err(buffer_err)?;
        let requirements = unsafe { device.get_buffer_memory_requirements(buffer) };
        let memory = match memory::allocate(device, props, requirements, flags) {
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
        })
    }

    pub(super) fn bytes(&self, device: &ash::Device) -> Result<Vec<u8>, Error> {
        let pointer =
            unsafe { device.map_memory(self.memory, 0, self.size, vk::MemoryMapFlags::empty()) }
                .map_err(|_| Error::Memory)?;
        let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), self.size as usize) }
            .to_vec();
        unsafe { device.unmap_memory(self.memory) };
        Ok(bytes)
    }

    pub(super) fn destroy(&self, device: &ash::Device) {
        unsafe {
            device.destroy_buffer(self.buffer, None);
            device.free_memory(self.memory, None);
        }
    }
}

fn buffer_err(result: vk::Result) -> Error {
    eprintln!("vk buffer: {result:?}");
    Error::Memory
}
