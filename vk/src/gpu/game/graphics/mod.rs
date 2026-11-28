//! Guest-owned graphics resources. No shaders or geometry are supplied by the host.
//!
//! Native stages, texel buffers and multisample attachments preserve the same
//! ownership and physical-completion boundaries. Uploads/readbacks are tightly
//! packed; NVN owns guest tiling and descriptor-backed resource lifetimes.
mod retained_device;
mod samplers;
pub use crate::gpu::logical::samplers::SamplerCapabilities;
pub use crate::gpu::logical::vertex_input::VertexDivisorCaps;
pub use samplers::{QualifiedSampler, RetainedSampler, SamplerOptions, SamplerViewRequirements};
pub(in crate::gpu::game) mod retained_heap;
pub use crate::gpu::logical::dma_buf::GraphicsStorageImport;
#[cfg(target_os = "linux")]
pub use crate::gpu::logical::dma_buf::{SealedStorage, StorageExporter};
pub use retained_device::{GeneratedCommandsCaps, GpuCaps, RetainedDevice};
pub use retained_heap::{
    GraphicsHeapArray, GraphicsHeapArrayOwner, GraphicsHeapBindingArray,
    GraphicsHeapBindingProduct, GraphicsHeapIdentity, GraphicsHeapPlan, GraphicsHeapSnapshot,
    HeapDescriptor, OrdinalOperand, TAPE_ORDINAL_END,
};
mod astc;
pub use astc::ASTC_TABLES;
pub const ASTC_BLOCK_PLANE_SPIRV: &[u8] = include_bytes!("astc/blocks.comp.spv");
pub const ASTC_DIRECT_IMAGE_SPIRV: &[u8] = include_bytes!("astc/direct.comp.spv");
mod blit;
mod clear;
pub(super) mod command;
pub(super) mod descriptors;
mod detile;
pub use detile::{TILED_ALIAS_SPIRV, TextureDetile, TextureRetileWords};
mod device_capture;
mod device_pipeline;
pub use crate::gpu::cooperative::compatible_device as supports_cooperative_f16;
pub use crate::gpu::pipeline_cache::DeviceArtifacts;
pub use device_capture::{DeviceComputeCapture, DeviceGraphicsCapture};
pub use device_pipeline::{
    DeviceGraphicsOptions, DeviceShaderStage, create_device_compute,
    create_device_compute_artifact, create_device_graphics,
};
mod download;
pub(super) mod heap;
pub(in crate::gpu) mod libraries;
pub use download::{RecordedTextureReadback, RgbaImage, TextureReadback, TextureReadbackTicket};
mod draw;
pub(in crate::gpu::game) use draw::state::DrawState;
mod dynamic;
mod fixed;
pub use fixed::GraphicsRecipe;
mod image_bindings;
pub use image_bindings::{ImageBindingGroups, ImageBindingUpdate, ImageBindings};
mod mesh;
mod multisample;
pub use multisample::{SampleComponent, SamplePlaneLayout};
mod output;
mod overlay;
pub use output::NativeOutputState;
mod packet;
mod pipeline;
mod preparation;
pub(in crate::gpu::game) use preparation::PreparedNative;
mod shader_words;
mod shading_rate;
pub use crate::gpu::shading_rate::Capabilities as FragmentRateCaps;
pub use shader_words::{ShaderWordSource, ShaderWords};
pub use shading_rate::palette as rate_palette;
pub use shading_rate::retained::{RateKernel, RatePass};
mod texel;
pub(in crate::gpu::game) mod texture;
pub use texture::compatible_texture_view_formats;
mod upload;
mod vertex;
mod vertex_format;
pub use vertex_format::vertex_format_bytes;

pub use super::{PresentOverlay, PresentTimings};
pub use ash::vk as api;
use ash::vk;
pub use packet::*;
use std::collections::HashMap;

#[derive(Default)]
pub struct Graphics {
    heap_cache: heap::cache::Cache,
    descriptor_liveness: u64,
    texture_generation: u64,
    texture_memory: std::sync::Arc<texture::AllocationTotals>,
    shading_rate: shading_rate::Converter,
    multisample: multisample::Pipelines,
    pub(super) astc: astc::Decoder,
    detiler: detile::Detiler,
    pub(super) images: HashMap<u64, texture::Texture>,
    views: HashMap<u64, texture::View>,
    image_view_owners: ViewOwners,
    texels: HashMap<u64, texel::View>,
    texel_view_owners: ViewOwners,
    samplers: HashMap<u64, texture::sampler::Sampler>,
    pipelines: HashMap<u64, pipeline::Pipeline>,
    overlays: [Option<overlay::Overlay>; super::present::PRESENT_SLOTS],
    pub(super) present: Option<super::present::Present>,
    /// Acquire fences whose swapchain was retired while the presentation
    /// engine still held the image. Destroyed only after they signal.
    pub(super) wsi_fences: Vec<vk::Fence>,
}

// Logical view counts preserve parent destruction guards without global scans.
#[derive(Default)]
struct ViewOwners(HashMap<u64, usize>);

impl ViewOwners {
    fn insert(&mut self, owner: u64) {
        *self.0.entry(owner).or_default() += 1;
    }

    fn remove(&mut self, owner: u64) {
        let count = self.0.get_mut(&owner).expect("removed view has an owner");
        *count -= 1;
        if *count == 0 {
            self.0.remove(&owner);
        }
    }

    fn contains(&self, owner: u64) -> bool {
        self.0.contains_key(&owner)
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

impl Graphics {
    // Installed views, samplers and texel views cannot be replaced in place.
    // Texture initialization only grows while views are registered. A pool
    // reset happens after their removal, which already revokes this stamp.
    fn invalidate_descriptor_recipes(&mut self) {
        self.descriptor_liveness = self
            .descriptor_liveness
            .checked_add(1)
            .expect("descriptor liveness revision exhausted");
    }

    pub(super) fn vacant_texture_id(&self) -> Option<u64> {
        (0..=u64::MAX)
            .rev()
            .find(|id| !self.images.contains_key(id) && !self.views.contains_key(id))
    }

    pub(super) fn dependency_image(&self, view: u64) -> vk::Image {
        self.dependency_texture(view).handle
    }

    pub(super) fn dependency_texture(&self, view: u64) -> &texture::Texture {
        &self.images[&self.views[&view].image]
    }

    pub(super) fn destroy(&mut self, device: &ash::Device) {
        self.invalidate_descriptor_recipes();
        self.heap_cache.clear();
        self.shading_rate.destroy(device);
        self.multisample.destroy(device);
        self.astc.destroy(device);
        self.detiler.destroy(device);
        for (_, view) in self.texels.drain() {
            unsafe {
                device.destroy_buffer_view(view.handle, None);
            }
        }
        self.texel_view_owners.clear();
        if let Some(present) = self.present.take() {
            present.destroy(device, &mut self.wsi_fences);
        }
        super::present::release_wsi_fences(device, &mut self.wsi_fences, true);
        for overlay in self.overlays.iter_mut().filter_map(Option::take) {
            overlay.destroy(device);
        }
        for (_, pipeline) in self.pipelines.drain() {
            pipeline.destroy(device);
        }
        for (_, sampler) in self.samplers.drain() {
            unsafe { device.destroy_sampler(sampler.handle, None) };
        }
        for (_, view) in self.views.drain() {
            unsafe { device.destroy_image_view(view.handle, None) };
        }
        self.image_view_owners.clear();
        for (_, image) in self.images.drain() {
            image.destroy(device);
        }
    }
}

impl super::GameRenderer {
    /// Compile and retain every fixed backend helper before guest interaction.
    /// Capability-dependent helpers are only relevant when that native feature
    /// is enabled. This creates no guest texture, draw or dispatch operation.
    pub fn prepare_builtin_pipelines(&mut self) -> Result<(), crate::Error> {
        let started = std::time::Instant::now();
        let device = &self.logical.device;
        let cache = &self.logical.pipeline_cache;
        let capture = self.logical.pipeline_capture.as_ref();
        self.graphics.astc.prepare(
            device,
            cache,
            DeviceComputeCapture::new(capture, None, "vk.astc_decode"),
        )?;
        eprintln!(
            "vk: preparation helper ready=astc elapsed_ms={}",
            started.elapsed().as_millis()
        );
        self.graphics.detiler.prepare(
            device,
            cache,
            DeviceComputeCapture::new(capture, None, "vk.detile"),
        )?;
        eprintln!(
            "vk: preparation helper ready=detile elapsed_ms={}",
            started.elapsed().as_millis()
        );
        if self.logical.shading_rate.is_some() {
            self.graphics.shading_rate.prepare(
                device,
                cache,
                DeviceComputeCapture::new(capture, None, "vk.shading_rate"),
            )?;
            eprintln!(
                "vk: preparation helper ready=shading-rate elapsed_ms={}",
                started.elapsed().as_millis()
            );
        }
        Ok(())
    }
}
