//! Open a discrete AMD device with the FSR 4.1.1 features enabled.
//!
//! Integrated GPUs are skipped from their properties alone. This does not create
//! a swapchain, submit, or present.

use std::mem::ManuallyDrop;

use ash::vk;

use crate::Request;
use crate::assets;
use crate::error::Error;
use crate::reflect::Binding;

mod memory;
mod pipeline;
mod resources;
mod setup;

pub(crate) type PushFn = unsafe extern "system" fn(
    vk::CommandBuffer,
    vk::PipelineBindPoint,
    vk::PipelineLayout,
    u32,
    u32,
    *const vk::WriteDescriptorSet,
);

pub struct Upscaler {
    pub(crate) built: Option<Built>,
    pub(crate) gpu: Gpu,
}

pub(crate) struct Gpu {
    entry: ManuallyDrop<ash::Entry>,
    instance: ManuallyDrop<ash::Instance>,
    device: ManuallyDrop<ash::Device>,
    physical: vk::PhysicalDevice,
    family: u32,
    pub(crate) push: PushFn,
    pub(crate) name: String,
    ubo_align: u64,
}

pub(crate) struct Built {
    pub(crate) set: String,
    pub(crate) out_w: u32,
    pub(crate) out_h: u32,
    pub(crate) passes: Vec<PassGpu>,
    pub(crate) sampler: vk::Sampler,
    pub(crate) images: Vec<GpuImage>,
    pub(crate) buffers: Vec<GpuBuffer>,
    pub(crate) uploaded: bool,
    pub(crate) frame_index: u64,
    pub(crate) previous_render: (u32, u32),
    pub(crate) previous_pre_exposure: f32,
}

pub(crate) struct PassGpu {
    pub(crate) name: &'static str,
    pub(crate) pipeline: vk::Pipeline,
    pub(crate) layout: vk::PipelineLayout,
    pub(crate) set_layout: vk::DescriptorSetLayout,
    pub(crate) bindings: Vec<Binding>,
    pub(crate) local_x: u32,
}

pub(crate) struct GpuImage {
    pub(crate) role: &'static str,
    image: vk::Image,
    pub(crate) view: vk::ImageView,
    memory: vk::DeviceMemory,
}

impl GpuImage {
    pub(crate) fn raw(&self) -> vk::Image {
        self.image
    }
}

pub(crate) struct GpuBuffer {
    pub(crate) role: &'static str,
    pub(crate) buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    pub(crate) mapped: *mut u8,
}

impl Upscaler {
    /// Create the logical device. The next call that needs a presented frame is
    /// [`Self::build`] plus [`Self::record`], which the desktop runs on the Radeon.
    pub fn open() -> Result<Self, Error> {
        let gpu = Gpu::open()?;
        Ok(Self { built: None, gpu })
    }

    pub fn device_name(&self) -> &str {
        &self.gpu.name
    }

    /// Queue the desktop will submit on. This crate does not submit.
    pub fn queue_family(&self) -> u32 {
        self.gpu.family
    }

    pub fn build(&mut self, request: &Request) -> Result<(), Error> {
        if request.output_width == 0
            || request.output_height == 0
            || request.output_width > 3840
            || request.output_height > 2160
        {
            return Err(Error::Record("unsupported FSR output size".into()));
        }
        let set = assets::asset_set(
            request.output_width,
            request.output_height,
            request.ultra_performance,
        );
        let loaded = assets::load(&request.assets, &set)?;
        if let Some(previous) = self.built.take() {
            previous.destroy(self.gpu.device());
        }
        self.built = Some(self.gpu.resources(
            loaded,
            request.output_width,
            request.output_height,
        )?);
        Ok(())
    }
}

impl Drop for Upscaler {
    fn drop(&mut self) {
        if let Some(built) = self.built.take() {
            built.destroy(self.gpu.device());
        }
    }
}

impl Gpu {
    pub(crate) fn device(&self) -> &ash::Device {
        &self.device
    }

    pub(crate) fn align(&self) -> u64 {
        self.ubo_align
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            ManuallyDrop::drop(&mut self.device);
            ManuallyDrop::drop(&mut self.instance);
            ManuallyDrop::drop(&mut self.entry);
        }
    }
}
