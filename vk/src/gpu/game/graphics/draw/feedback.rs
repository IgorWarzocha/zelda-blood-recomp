use super::*;

/// Attachment geometry already proved while resolving the draw targets.
/// Feedback and alias checks borrow it instead of looking those views up again.
pub(super) struct TargetSpan {
    pub image: u64,
    pub base_level: u32,
    pub levels: u32,
    pub base_layer: u32,
    pub layers: u32,
    pub depth_slice: bool,
    pub usage: vk::ImageUsageFlags,
}

impl TargetSpan {
    pub(super) fn new(view: &View) -> Self {
        Self {
            image: view.image,
            base_level: view.base_level,
            levels: view.levels,
            base_layer: view.base_layer,
            layers: view.layers,
            depth_slice: view.depth_slice,
            usage: view.usage,
        }
    }
}

impl GameRenderer {
    pub(super) fn native_feedback_allowed(
        &self,
        kind: Option<vk::DescriptorType>,
        view: &View,
        target: &TargetSpan,
    ) -> bool {
        self.logical.attachment_feedback
            && matches!(
                kind,
                Some(
                    vk::DescriptorType::SAMPLED_IMAGE | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
                )
            )
            && view
                .usage
                .contains(vk::ImageUsageFlags::ATTACHMENT_FEEDBACK_LOOP_EXT)
            && target.usage.contains(
                vk::ImageUsageFlags::ATTACHMENT_FEEDBACK_LOOP_EXT | vk::ImageUsageFlags::SAMPLED,
            )
    }

    pub(super) fn transition_feedback(
        &self,
        command: vk::CommandBuffer,
        images: &[u64],
        entering: bool,
    ) {
        for id in images {
            let image = &self.graphics.images[id];
            let (old, new) = (
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::ATTACHMENT_FEEDBACK_LOOP_OPTIMAL_EXT,
            );
            super::super::command::image_barrier(
                &self.logical.device,
                command,
                image.handle,
                image.aspect,
                image.levels,
                image.layers,
                if entering { old } else { new },
                if entering { new } else { old },
            );
        }
    }
}

pub(super) fn overlaps(view: &View, target: &TargetSpan) -> bool {
    // Depth/stencil writes may touch the other aspect without maintenance7's
    // separateDepthStencilAttachmentAccess guarantee. Do not split those here.
    // A 3D view spans Z slices, not array layers; keep that case conservative.
    view.image == target.image
        && view.base_level < target.base_level + target.levels
        && target.base_level < view.base_level + view.levels
        && (view.depth_slice
            || target.depth_slice
            || (view.base_layer < target.base_layer + target.layers
                && target.base_layer < view.base_layer + view.layers))
}
