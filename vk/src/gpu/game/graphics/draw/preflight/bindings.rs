use super::super::super::pipeline::Pipeline;
use super::super::feedback::{TargetSpan, overlaps};
use super::attachments::ColorTargets;
use super::*;

/// A target view already resolved while admitting attachments.
pub(super) struct AdmittedTarget {
    pub slot: usize,
    pub view_id: u64,
    pub span: TargetSpan,
}

impl GameRenderer {
    /// Resolve each image descriptor and compare against the admitted targets
    /// once. A storage-layout fault depends on whole-image feedback membership,
    /// which may be established by a later sampled descriptor.
    pub(super) fn qualify_attachment_feedback(
        &self,
        packet: &DrawPacket<'_>,
        pipeline: &Pipeline,
        colors: &ColorTargets,
        depth: Option<&AdmittedTarget>,
        validation: &mut Validation,
    ) -> Vec<u64> {
        let mut feedback = Vec::new();
        let mut storage = Vec::new();
        for bound in packet.images {
            let (binding, element) = (bound.binding, bound.element);
            let kind = binding_kind(pipeline, binding);
            if kind == Some(vk::DescriptorType::SAMPLER)
                || kind.is_some_and(super::super::super::texel::is_texel)
            {
                continue;
            }
            let Some(view_id) = bound.view else {
                // The owning descriptor validator checks native null
                // capability and kind. A null image cannot alias a target.
                continue;
            };
            let Some(view) = self.graphics.views.get(&view_id) else {
                validation.require(
                    false, Error::Missing,
                    format_args!("feedback descriptor binding={binding} element={element} view={view_id:#x} missing"),
                );
                continue;
            };
            let sampled_feedback = self.logical.attachment_feedback
                && matches!(
                    kind,
                    Some(
                        vk::DescriptorType::SAMPLED_IMAGE
                            | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
                    )
                );
            if self.logical.attachment_feedback
                && kind == Some(vk::DescriptorType::STORAGE_IMAGE)
                && (colors.iter().any(|target| target.span.image == view.image)
                    || depth.is_some_and(|target| target.span.image == view.image))
            {
                storage.push((validation.checkpoint(), binding, element, view.image));
            }
            let mut overlap = false;
            for target in colors.iter().filter(|target| overlaps(view, &target.span)) {
                overlap = true;
                if !self.native_feedback_allowed(kind, view, &target.span) {
                    validation.require(false, Error::Unsupported, format_args!("descriptor binding={binding} element={element} view={view_id:#x} attachment_feedback color[{}] view={:?} image={:#x} native_capability={} rule=subresource_overlap", target.slot, Some(target.view_id), view.image, self.logical.attachment_feedback));
                }
            }
            if let Some(target) = depth.filter(|target| overlaps(view, &target.span)) {
                overlap = true;
                if !self.native_feedback_allowed(kind, view, &target.span) {
                    validation.require(false, Error::Unsupported, format_args!("descriptor binding={binding} element={element} view={view_id:#x} attachment_feedback depth image={:#x} native_capability={} rule=subresource_overlap", view.image, self.logical.attachment_feedback));
                }
            }
            // Membership does not prove eligibility. The overlap above may
            // already have rejected an ineligible view or target.
            if overlap && sampled_feedback && !feedback.contains(&view.image) {
                feedback.push(view.image);
            }
        }
        for (checkpoint, binding, element, image) in storage.into_iter().rev() {
            if feedback.contains(&image) {
                validation.insert_fault(
                    checkpoint, Error::Unsupported,
                    format_args!("descriptor binding={binding} element={element} storage image={image:#x} cannot use attachment-feedback layout"),
                );
            }
        }
        feedback
    }
}

/// Admission stores descriptor bindings sorted and unique.
fn binding_kind(pipeline: &Pipeline, binding: u32) -> Option<vk::DescriptorType> {
    pipeline
        .bindings
        .binary_search_by_key(&binding, |row| row.binding)
        .ok()
        .map(|index| pipeline.bindings[index].kind)
}
