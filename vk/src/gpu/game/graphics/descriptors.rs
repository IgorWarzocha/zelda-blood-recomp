mod bindings;
mod index;
mod layout;
mod lifetime;
pub(super) mod recipe;
pub(super) mod runtime;
mod uses;
mod write;
pub(in crate::gpu::game) use uses::Uses;

use super::draw::preflight::Validation;
use super::{
    super::{BufferBinding, GameRenderer},
    DescriptorBinding, ImageBinding,
};
use crate::{Error, gpu::resource_identity::Identity};
use ash::vk;
use std::sync::Arc;

/// Each validated entry owns its slot, current source and driver facts together.
/// Heap hits consume these entries directly; set writes marshal contiguous driver arrays.
#[derive(Clone)]
pub(super) struct ResolvedBuffer {
    pub(super) info: vk::DescriptorBufferInfo,
    pub(super) slot: (u32, u32, vk::DescriptorType),
    pub(super) source: u64,
    pub(super) stages: vk::ShaderStageFlags,
    pub(super) identity: Identity,
    pub(super) heap_address: Option<u64>,
}

#[derive(Clone)]
pub(super) struct ResolvedImage {
    pub(super) info: vk::DescriptorImageInfo,
    pub(super) slot: (u32, u32, vk::DescriptorType),
    pub(super) source: (Option<u64>, Option<u64>),
    pub(super) texel: vk::BufferView,
    pub(super) stages: vk::ShaderStageFlags,
    pub(super) storage_write: bool,
    pub(super) view_identity: Option<Identity>,
    pub(super) sampler_identity: Option<Identity>,
}

/// Resolved once, before descriptor pool allocation or GPU command recording.
#[derive(Clone)]
pub(super) struct ResolvedDescriptors {
    pub(super) buffers: Arc<[ResolvedBuffer]>,
    pub(super) images: Arc<[ResolvedImage]>,
    sizes: Arc<[vk::DescriptorPoolSize]>,
}

impl ResolvedDescriptors {
    pub(super) fn feedback_layout(&mut self, views: &[vk::ImageView]) {
        if views.is_empty() {
            return;
        }
        for image in Arc::make_mut(&mut self.images) {
            if views.contains(&image.info.image_view) {
                image.info.image_layout = vk::ImageLayout::ATTACHMENT_FEEDBACK_LOOP_OPTIMAL_EXT;
            }
        }
    }
}

impl GameRenderer {
    pub(in super::super) fn resource_descriptors(
        &mut self,
        set_layout: vk::DescriptorSetLayout,
        declared: &[DescriptorBinding],
        bound_buffers: &[BufferBinding],
        bound_images: &[ImageBinding],
    ) -> Result<(super::super::descriptor_arena::Lease, Uses), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let limits = self.adapter.limits;
        let mut validation = Validation::default();
        let resolved = self.validate_descriptors(
            declared,
            bound_buffers,
            bound_images,
            &limits,
            false,
            &mut validation,
        );
        validation.result()?;
        let uses = self.descriptor_uses(&resolved)?;
        self.allocate_descriptors(set_layout, resolved)
            .map(|lease| (lease, uses))
    }
}
