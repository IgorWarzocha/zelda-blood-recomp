//! Own a standalone FSR device or borrow the renderer's enabled device.

use std::sync::Arc;

use ash::vk;

use crate::Request;
use crate::assets;
use crate::error::Error;
use crate::reflect::Binding;

mod memory;
pub(crate) mod pipeline;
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

/// A borrowed diagnostic observer of actual successfully installed compute pipelines.
/// It must not retain these borrowed words, submit work or wait for GPU completion.
pub trait ComputeObserver {
    fn installed(&self, name: &'static str, pipeline: vk::Pipeline, words: &[u32]);
}

pub struct Upscaler {
    pub(crate) built: Option<Built>,
    pub(crate) gpu: Gpu,
}

// Mapped pointers address allocations owned by this context; all access to them
// requires exclusive build/record/drop access. Moving the context does not move
// those allocations. Borrowed device/loader lifetime is retained by a Send+Sync
// owner. GPU completion and external device synchronization remain the caller's
// contract. Do not implement Sync: mapped resources are not shared-access state.
unsafe impl Send for Upscaler {}

pub(crate) struct Gpu {
    ownership: Ownership,
    instance: ash::Instance,
    device: ash::Device,
    physical: vk::PhysicalDevice,
    family: u32,
    pub(crate) push: PushFn,
    pub(crate) name: String,
    ubo_align: u64,
    storage_align: u64,
}

enum Ownership {
    Owned { _entry: ash::Entry },
    Borrowed { _owner: Arc<dyn Send + Sync> },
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
    /// Create a standalone discrete AMD logical device with FSR prerequisites.
    pub fn open() -> Result<Self, Error> {
        let gpu = Gpu::open()?;
        Ok(Self { built: None, gpu })
    }

    /// Attach to the renderer's existing device, without submitting or waiting.
    ///
    /// # Safety
    /// Handles must describe the same live Vulkan 1.3 device and a compute queue
    /// family enabled at creation. `enabled` must attest features/extensions
    /// actually enabled, not merely supported. `owner` must keep the instance,
    /// device and Vulkan loader alive until released. The caller must retire all
    /// recorded FSR work before rebuilding or dropping this context, and serialize
    /// access to its resources across frames. This crate never waits on the GPU.
    pub unsafe fn from_device(
        instance: ash::Instance,
        device: ash::Device,
        physical: vk::PhysicalDevice,
        family: u32,
        enabled: crate::Facts,
        owner: Arc<dyn Send + Sync>,
    ) -> Result<Self, Error> {
        let gpu = unsafe { Gpu::borrow(instance, device, physical, family, enabled, owner) }?;
        Ok(Self { built: None, gpu })
    }

    pub fn device_name(&self) -> &str {
        &self.gpu.name
    }

    /// Queue the desktop will submit on. This crate does not submit.
    pub fn queue_family(&self) -> u32 {
        self.gpu.family
    }

    /// The caller must retire all prior recorded FSR work before rebuilding.
    pub fn build(&mut self, request: &Request) -> Result<(), Error> {
        self.build_inner(request, None)
    }

    /// Build the same passes with executable-statistics capture and an observer.
    ///
    /// # Safety
    /// The actual logical device must have pipelineExecutableInfo enabled.
    /// The observer must query only this device and must not destroy the pipeline.
    /// All prior consumers must be retired, as for build().
    pub unsafe fn build_captured(
        &mut self,
        request: &Request,
        observer: &dyn ComputeObserver,
    ) -> Result<(), Error> {
        self.build_inner(request, Some(observer))
    }

    fn build_inner(
        &mut self,
        request: &Request,
        observer: Option<&dyn ComputeObserver>,
    ) -> Result<(), Error> {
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
            observer,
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

    pub(crate) fn storage_align(&self) -> u64 {
        self.storage_align
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        if matches!(self.ownership, Ownership::Owned { .. }) {
            unsafe {
                self.device.destroy_device(None);
                self.instance.destroy_instance(None);
            }
        }
    }
}
