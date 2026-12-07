//! Retained Vulkan graphics building blocks shared by NVN and host presentation.
mod astc {
    mod tables;
    pub use tables::TABLES as ASTC_TABLES;
}
pub use astc::ASTC_TABLES;
pub const ASTC_BLOCK_PLANE_SPIRV: &[u8] = include_bytes!("astc/blocks.comp.spv");
pub const ASTC_DIRECT_IMAGE_SPIRV: &[u8] = include_bytes!("astc/direct.comp.spv");
pub const ASTC_BC7_ENCODE_SPIRV: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/astc-bc7.comp.spv"));
pub const TILED_ALIAS_SPIRV: &[u8] = include_bytes!("detile/alias.comp.spv");

pub(super) mod command;
mod device_capture;
mod device_pipeline;
mod fixed;
mod overlay;
mod packet;
mod retained_device;
pub(in crate::gpu::game) mod retained_heap;
mod samplers;
mod shading_rate {
    mod attachment;
    mod kernel;
    pub mod palette;
    mod pipeline;
    pub mod retained;
    pub(super) use attachment::Attachment as Allocation;
    pub(super) use pipeline::Converter;
}
pub(in crate::gpu::game) mod texture;
mod upload;

pub use crate::gpu::logical::dma_buf::GraphicsStorageImport;
#[cfg(target_os = "linux")]
pub use crate::gpu::logical::dma_buf::{SealedStorage, StorageExporter};
pub use crate::gpu::logical::dynamic_state3::DynamicState3Caps;
pub use crate::gpu::logical::samplers::SamplerCapabilities;
pub use crate::gpu::logical::vertex_input::VertexDivisorCaps;
pub use crate::gpu::pipeline_cache::{DeviceArtifacts, DomainVerification};
pub use crate::gpu::shading_rate::Capabilities as FragmentRateCaps;
pub use device_capture::{DeviceComputeCapture, DeviceGraphicsCapture};
pub use device_pipeline::{
    DeviceGraphicsOptions, DeviceShaderStage, GraphicsLibraryPart, create_device_compute_artifact,
    create_device_graphics, create_device_graphics_fixed_library, create_device_graphics_library,
    link_device_graphics_libraries,
};
pub use fixed::GraphicsRecipe;
pub use packet::{
    ColorState, DepthState, RasterState, ShadingRateState, TextureSpec, TextureUpload,
};
pub use retained_device::{GeneratedCommandsCaps, GpuCaps, HostImportedMemory, RetainedDevice};
pub use retained_heap::{
    GraphicsHeapArray, GraphicsHeapArrayOwner, GraphicsHeapBindingArray,
    GraphicsHeapBindingProduct, GraphicsHeapIdentity, GraphicsHeapPlan, GraphicsHeapSnapshot,
    HeapDescriptor, OrdinalOperand, TAPE_ORDINAL_END, reserve_image_pool, reserve_image_slots,
    reserve_sampler_pool,
};
pub use samplers::{QualifiedSampler, RetainedSampler, SamplerOptions, SamplerViewRequirements};
pub use shading_rate::palette as rate_palette;
pub use shading_rate::retained::{RateKernel, RatePass};
pub use texture::compatible_texture_view_formats;

/// Fixed element widths shared by native fetch, texel and image compatibility.
/// Width establishes byte geometry only. Format feature support is separate.
pub fn vertex_format_bytes(format: vk::Format) -> Option<u64> {
    Some(match format.as_raw() {
        1 | 9..=15 => 1,
        2..=8 | 16..=22 | 70..=76 => 2,
        23..=36 => 3,
        37..=69 | 77..=83 | 98..=100 | 122..=123 => 4,
        84..=90 => 6,
        91..=97 | 101..=103 | 110..=112 => 8,
        104..=106 => 12,
        107..=109 | 113..=115 => 16,
        116..=118 => 24,
        119..=121 => 32,
        _ => return None,
    })
}

pub use super::{PresentOverlay, PresentTimings};
pub use ash::vk as api;
use ash::vk;
use std::collections::HashMap;

#[derive(Default)]
pub struct Graphics {
    texture_generation: u64,
    texture_memory: std::sync::Arc<texture::AllocationTotals>,
    pub(super) images: HashMap<u64, texture::Texture>,
    overlays: [Option<overlay::Overlay>; super::present::PRESENT_SLOTS],
    pub(super) present: Option<super::present::Present>,
    /// Acquire fences whose swapchain was retired while the presentation
    /// engine still held the image. Destroyed only after they signal.
    pub(super) wsi_fences: Vec<vk::Fence>,
}

impl Graphics {
    pub(super) fn vacant_texture_id(&self) -> Option<u64> {
        (0..=u64::MAX)
            .rev()
            .find(|id| !self.images.contains_key(id))
    }

    pub(super) fn destroy(&mut self, device: &ash::Device) {
        if let Some(present) = self.present.take() {
            present.destroy(device, &mut self.wsi_fences);
        }
        super::present::release_wsi_fences(device, &mut self.wsi_fences, true);
        for overlay in self.overlays.iter_mut().filter_map(Option::take) {
            overlay.destroy(device);
        }
        for (_, image) in self.images.drain() {
            image.destroy(device);
        }
    }
}
