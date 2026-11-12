mod bindings;
mod layout;
mod lifetime;
mod write;

use super::draw::preflight::Validation;
use super::{
    super::{BufferBinding, GameRenderer},
    DescriptorBinding, ImageBinding,
};
use crate::Error;
use ash::vk;

/// Resolved once, before descriptor pool allocation or GPU command recording.
pub(super) struct ResolvedDescriptors {
    pub(super) buffers: Vec<vk::DescriptorBufferInfo>,
    pub(super) images: Vec<vk::DescriptorImageInfo>,
    pub(super) texels: Vec<vk::BufferView>,
    pub(super) buffer_keys: Vec<(u32, u32, vk::DescriptorType)>,
    pub(super) buffer_sources: Vec<u64>,
    pub(super) image_keys: Vec<(u32, u32, vk::DescriptorType)>,
    pub(super) image_sources: Vec<(Option<u64>, Option<u64>)>,
    sizes: Vec<vk::DescriptorPoolSize>,
}

impl ResolvedDescriptors {
    pub(super) fn feedback_layout(&mut self, views: &[vk::ImageView]) {
        for info in &mut self.images {
            if views.contains(&info.image_view) {
                info.image_layout = vk::ImageLayout::ATTACHMENT_FEEDBACK_LOOP_OPTIMAL_EXT;
            }
        }
    }
}

impl GameRenderer {
    pub(in super::super) fn resource_descriptors(
        &self,
        set_layout: vk::DescriptorSetLayout,
        declared: &[DescriptorBinding],
        bound_buffers: &[BufferBinding],
        bound_images: &[ImageBinding],
    ) -> Result<(vk::DescriptorPool, vk::DescriptorSet), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let limits = unsafe {
            self.loaded
                .instance()
                .get_physical_device_properties(self.adapter.physical)
        }
        .limits;
        let mut validation = Validation::default();
        let resolved = self.validate_descriptors(
            declared,
            bound_buffers,
            bound_images,
            &limits,
            &mut validation,
        );
        validation.result()?;
        self.allocate_descriptors(set_layout, resolved)
    }
}
