//! Image and buffer allocation, binding, and host mapping.

use ash::vk;

use super::{Gpu, GpuBuffer, GpuImage};
use crate::error::Error;

pub(super) fn make_image(
    gpu: &Gpu,
    role: &'static str,
    format: vk::Format,
    width: u32,
    height: u32,
) -> Result<GpuImage, Error> {
    let info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(
            vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_DST
                | vk::ImageUsageFlags::TRANSFER_SRC,
        );
    let image = unsafe { gpu.device().create_image(&info, None) }
        .map_err(|err| Error::Vulkan("vkCreateImage", err.as_raw()))?;
    let memory = match bind_image(gpu, image) {
        Ok(memory) => memory,
        Err(err) => {
            unsafe { gpu.device().destroy_image(image, None) };
            return Err(err);
        }
    };
    let view_info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(format)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        });
    let view = match unsafe { gpu.device().create_image_view(&view_info, None) } {
        Ok(view) => view,
        Err(err) => {
            unsafe {
                gpu.device().free_memory(memory, None);
                gpu.device().destroy_image(image, None);
            }
            return Err(Error::Vulkan("vkCreateImageView", err.as_raw()));
        }
    };
    Ok(GpuImage {
        role,
        image,
        view,
        memory,
    })
}

pub(super) fn make_buffer(
    gpu: &Gpu,
    role: &'static str,
    size: u64,
    host: bool,
    usage: vk::BufferUsageFlags,
) -> Result<GpuBuffer, Error> {
    let info = vk::BufferCreateInfo::default().size(size).usage(usage);
    let buffer = unsafe { gpu.device().create_buffer(&info, None) }
        .map_err(|err| Error::Vulkan("vkCreateBuffer", err.as_raw()))?;
    let (memory, mapped) = match bind_buffer(gpu, buffer, host) {
        Ok(bound) => bound,
        Err(err) => {
            unsafe { gpu.device().destroy_buffer(buffer, None) };
            return Err(err);
        }
    };
    Ok(GpuBuffer {
        role,
        buffer,
        memory,
        mapped,
    })
}

fn bind_image(gpu: &Gpu, image: vk::Image) -> Result<vk::DeviceMemory, Error> {
    let req = unsafe { gpu.device().get_image_memory_requirements(image) };
    let memory = allocate(gpu, req, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
    unsafe { gpu.device().bind_image_memory(image, memory, 0) }.map_err(|err| {
        unsafe { gpu.device().free_memory(memory, None) };
        Error::Vulkan("vkBindImageMemory", err.as_raw())
    })?;
    Ok(memory)
}

fn bind_buffer(
    gpu: &Gpu,
    buffer: vk::Buffer,
    host: bool,
) -> Result<(vk::DeviceMemory, *mut u8), Error> {
    let req = unsafe { gpu.device().get_buffer_memory_requirements(buffer) };
    let flags = if host {
        vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT
    } else {
        vk::MemoryPropertyFlags::DEVICE_LOCAL
    };
    let memory = allocate(gpu, req, flags)?;
    if let Err(err) = unsafe { gpu.device().bind_buffer_memory(buffer, memory, 0) } {
        unsafe { gpu.device().free_memory(memory, None) };
        return Err(Error::Vulkan("vkBindBufferMemory", err.as_raw()));
    }
    if !host {
        return Ok((memory, std::ptr::null_mut()));
    }
    let mapped = unsafe {
        gpu.device()
            .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
    }
    .map_err(|err| {
        unsafe { gpu.device().free_memory(memory, None) };
        Error::Vulkan("vkMapMemory", err.as_raw())
    })?;
    Ok((memory, mapped.cast()))
}

fn allocate(
    gpu: &Gpu,
    req: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
) -> Result<vk::DeviceMemory, Error> {
    let props = unsafe {
        gpu.instance
            .get_physical_device_memory_properties(gpu.physical)
    };
    let mut index = None;
    for candidate in 0..props.memory_type_count {
        let kind = props.memory_types[candidate as usize];
        if req.memory_type_bits & (1 << candidate) != 0 && kind.property_flags.contains(flags) {
            index = Some(candidate);
            break;
        }
    }
    let Some(memory_type_index) = index else {
        return Err(Error::Vulkan("vkAllocateMemory", -1));
    };
    let info = vk::MemoryAllocateInfo::default()
        .allocation_size(req.size)
        .memory_type_index(memory_type_index);
    unsafe { gpu.device().allocate_memory(&info, None) }
        .map_err(|err| Error::Vulkan("vkAllocateMemory", err.as_raw()))
}
