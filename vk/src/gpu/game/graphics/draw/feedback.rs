use super::*;

impl GameRenderer {
    pub(super) fn native_feedback_allowed(
        &self,
        kind: Option<vk::DescriptorType>,
        view: &View,
        target: &View,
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

    // Transition the whole image: a sampled view can span the attachment mip
    // and other mips, and every subresource of a descriptor must match its layout.
    pub(super) fn feedback_images(&self, packet: &DrawPacket<'_>) -> Vec<u64> {
        if !self.logical.attachment_feedback {
            return Vec::new();
        }
        let Some(pipeline) = self.graphics.pipelines.get(&packet.pipeline) else {
            return Vec::new();
        };
        let mut images = Vec::new();
        for bound in packet.images {
            if !pipeline.bindings.iter().any(|b| {
                b.binding == bound.binding
                    && matches!(
                        b.kind,
                        vk::DescriptorType::SAMPLED_IMAGE
                            | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
                    )
            }) {
                continue;
            }
            let Some(view) = bound.view.and_then(|id| self.graphics.views.get(&id)) else {
                continue;
            };
            if packet
                .colors
                .iter()
                .filter_map(|c| c.view)
                .chain(packet.depth.iter().map(|d| d.view))
                .filter_map(|id| self.graphics.views.get(&id))
                .any(|target| overlaps(target, view))
                && !images.contains(&view.image)
            {
                images.push(view.image);
            }
        }
        images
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

pub(super) fn overlaps(a: &View, b: &View) -> bool {
    // Depth/stencil writes may touch the other aspect without maintenance7's
    // separateDepthStencilAttachmentAccess guarantee. Do not split those here.
    a.image == b.image
        && a.base_level < b.base_level + b.levels
        && b.base_level < a.base_level + a.levels
        // A 3D view spans Z slices, not array layers; keep that case conservative.
        && (a.depth_slice || b.depth_slice
            || (a.base_layer < b.base_layer + b.layers && b.base_layer < a.base_layer + a.layers))
}
