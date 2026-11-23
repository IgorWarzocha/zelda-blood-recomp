//! Built upscaler resources, initialization, and ordered teardown.

use ash::vk;

use super::memory::{make_buffer, make_image};
use super::pipeline::{destroy_passes, linear_sampler, pass_pipeline};
use super::{Built, Gpu, GpuBuffer, GpuImage};
use crate::assets::Loaded;
use crate::error::Error;

impl Gpu {
    pub(super) fn resources(
        &self,
        loaded: Loaded,
        width: u32,
        height: u32,
        observer: Option<&dyn super::ComputeObserver>,
    ) -> Result<Built, Error> {
        let sampler = linear_sampler(self.device())?;
        let mut passes = match crate::temporal::pipeline(self.device(), sampler, observer) {
            Ok(pass) => vec![pass],
            Err(err) => {
                unsafe { self.device().destroy_sampler(sampler, None) };
                return Err(err);
            }
        };
        for pass in &loaded.passes {
            match pass_pipeline(
                self.device(),
                pass.name,
                &pass.words,
                &pass.reflection,
                sampler,
                observer,
            ) {
                Ok(pipeline) => passes.push(pipeline),
                Err(err) => {
                    destroy_passes(self.device(), &passes);
                    unsafe { self.device().destroy_sampler(sampler, None) };
                    return Err(err);
                }
            }
        }
        let tier2160 = width > 1920 || height > 1080;
        let images = match internal_images(self, width, height) {
            Ok(images) => images,
            Err(err) => {
                destroy_passes(self.device(), &passes);
                unsafe { self.device().destroy_sampler(sampler, None) };
                return Err(err);
            }
        };
        let buffers = match internal_buffers(self, &loaded.initializer, tier2160) {
            Ok(buffers) => buffers,
            Err(err) => {
                destroy_images(self.device(), &images);
                destroy_passes(self.device(), &passes);
                unsafe { self.device().destroy_sampler(sampler, None) };
                return Err(err);
            }
        };
        if let Some(tensor) = buffers.iter().find(|buffer| buffer.role == "tensor") {
            write_tensor(tensor, width, height);
        }
        Ok(Built {
            set: loaded.set,
            out_w: width,
            out_h: height,
            passes,
            sampler,
            images,
            buffers,
            uploaded: false,
            frame_index: 0,
            previous_render: (0, 0),
            previous_pre_exposure: 0.0,
        })
    }
}

fn internal_images(gpu: &Gpu, width: u32, height: u32) -> Result<Vec<GpuImage>, Error> {
    let mip = crate::passes::ceil_div(width, 16).max(1);
    let mip_h = crate::passes::ceil_div(height, 16).max(1);
    let specs = [
        ("recurrent", vk::Format::R8G8B8A8_UNORM, width, height),
        ("history", vk::Format::R16G16B16A16_SFLOAT, width, height),
        (
            "reprojected",
            vk::Format::R16G16B16A16_SFLOAT,
            width,
            height,
        ),
        ("mlsr", vk::Format::R16G16B16A16_SFLOAT, width, height),
        ("exposure", vk::Format::R32_SFLOAT, 2, 1),
        ("exposure_identity", vk::Format::R32_SFLOAT, 2, 1),
        ("spd_atomic", vk::Format::R32_UINT, 1, 1),
        ("spd_mip5", vk::Format::R32_SFLOAT, mip, mip_h),
    ];
    let mut images = Vec::new();
    for (role, format, w, h) in specs {
        match make_image(gpu, role, format, w, h) {
            Ok(image) => images.push(image),
            Err(err) => {
                destroy_images(gpu.device(), &images);
                return Err(err);
            }
        }
    }
    Ok(images)
}

fn internal_buffers(
    gpu: &Gpu,
    initializer: &[u8],
    tier2160: bool,
) -> Result<Vec<GpuBuffer>, Error> {
    let scratch = if tier2160 { 83_232_256 } else { 20_880_256 };
    let specs = [
        (
            "scratch",
            scratch,
            false,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
        ),
        (
            "initializer",
            131_072,
            false,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
        ),
        ("staging", 131_072, true, vk::BufferUsageFlags::TRANSFER_SRC),
        (
            "ubo",
            gpu.align() * 4 * 8,
            true,
            vk::BufferUsageFlags::UNIFORM_BUFFER | vk::BufferUsageFlags::STORAGE_BUFFER,
        ),
        ("tensor", 512, true, vk::BufferUsageFlags::UNIFORM_BUFFER),
    ];
    let mut buffers = Vec::new();
    for (role, size, host, usage) in specs {
        match make_buffer(gpu, role, size, host, usage) {
            Ok(buffer) => buffers.push(buffer),
            Err(err) => {
                destroy_buffers(gpu.device(), &buffers);
                return Err(err);
            }
        }
    }
    if let Some(staging) = buffers.iter().find(|buffer| buffer.role == "staging") {
        if !staging.mapped.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    initializer.as_ptr(),
                    staging.mapped,
                    initializer.len(),
                )
            };
        }
    }
    Ok(buffers)
}

fn write_tensor(buffer: &GpuBuffer, width: u32, height: u32) {
    if buffer.mapped.is_null() {
        return;
    }
    let aw = (width + 7) & !7;
    let ah = (height + 7) & !7;
    const SHIFT: [u32; 17] = [1, 0, 1, 1, 2, 2, 2, 3, 3, 3, 2, 2, 1, 1, 0, 0, 0];
    unsafe { std::ptr::write_bytes(buffer.mapped, 0, 512) };
    for (index, shift) in SHIFT.iter().enumerate() {
        let base = buffer.mapped.cast::<u32>();
        unsafe {
            *base.add(index * 4) = aw >> shift;
            *base.add(index * 4 + 1) = ah >> shift;
        }
    }
}

impl Built {
    pub(crate) fn destroy(self, device: &ash::Device) {
        destroy_buffers(device, &self.buffers);
        destroy_images(device, &self.images);
        destroy_passes(device, &self.passes);
        unsafe { device.destroy_sampler(self.sampler, None) };
    }

    pub(crate) fn image(&self, role: &str) -> Option<&GpuImage> {
        self.images.iter().find(|image| image.role == role)
    }

    pub(crate) fn buffer(&self, role: &str) -> Option<&GpuBuffer> {
        self.buffers.iter().find(|buffer| buffer.role == role)
    }
}

fn destroy_images(device: &ash::Device, images: &[GpuImage]) {
    for image in images {
        unsafe {
            device.destroy_image_view(image.view, None);
            device.destroy_image(image.image, None);
            device.free_memory(image.memory, None);
        }
    }
}

fn destroy_buffers(device: &ash::Device, buffers: &[GpuBuffer]) {
    for buffer in buffers {
        unsafe {
            if !buffer.mapped.is_null() {
                device.unmap_memory(buffer.memory);
            }
            device.destroy_buffer(buffer.buffer, None);
            device.free_memory(buffer.memory, None);
        }
    }
}
