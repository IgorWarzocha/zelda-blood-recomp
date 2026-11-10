//! Guest-owned graphics resources. No shaders or geometry are supplied by the host.
//!
//! This slice accepts vertex/fragment and task/mesh pipelines with set-zero
//! buffer/image descriptors and single-sample attachments. Geometry/tessellation
//! stages, texel-buffer descriptors, attachment feedback, multisampling, and 2D views of
//! 3D slices need their own paths; callers must reject them rather than lower
//! them to a different operation. Uploads/readbacks are tightly packed; the NVN
//! layer owns detiling and retiling, and retains descriptor-backed resources.
mod astc;
mod blit;
mod clear;
pub(super) mod command;
mod descriptors;
mod download;
pub use download::{RecordedTextureReadback, RgbaImage, TextureReadback, TextureReadbackTicket};
mod draw;
mod mesh;
mod overlay;
mod packet;
mod pipeline;
mod texture;
mod upload;
mod vertex;

pub use super::{PresentOverlay, PresentTimings};
pub use ash::vk as api;
use ash::vk;
pub use packet::*;
use std::collections::HashMap;

#[derive(Default)]
pub struct Graphics {
    pub(super) astc: astc::Decoder,
    pub(super) images: HashMap<u64, texture::Texture>,
    views: HashMap<u64, texture::View>,
    samplers: HashMap<u64, vk::Sampler>,
    pipelines: HashMap<u64, pipeline::Pipeline>,
    overlays: [Option<overlay::Overlay>; super::present::PRESENT_SLOTS],
    pub(super) present: Option<super::present::Present>,
}

impl Graphics {
    pub(super) fn destroy(&mut self, device: &ash::Device) {
        self.astc.destroy(device);
        if let Some(present) = self.present.take() {
            present.destroy(device);
        }
        for overlay in self.overlays.iter_mut().filter_map(Option::take) {
            overlay.destroy(device);
        }
        for (_, pipeline) in self.pipelines.drain() {
            pipeline.destroy(device);
        }
        for (_, sampler) in self.samplers.drain() {
            unsafe { device.destroy_sampler(sampler, None) };
        }
        for (_, view) in self.views.drain() {
            unsafe { device.destroy_image_view(view.handle, None) };
        }
        for (_, image) in self.images.drain() {
            image.destroy(device);
        }
    }
}
