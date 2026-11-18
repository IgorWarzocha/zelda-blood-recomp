use super::super::super::pipeline::Pipeline;
use super::*;

impl GameRenderer {
    pub(super) fn preflight_bindings(
        &self,
        packet: &DrawPacket<'_>,
        pipeline: Option<&Pipeline>,
        limits: &vk::PhysicalDeviceLimits,
        feedback: &[u64],
        owner: Option<&super::super::super::ImageBindings>,
        validation: &mut Validation,
    ) -> Option<super::super::super::descriptors::recipe::Selected> {
        // Disjoint mip/layer ranges are ordinary simultaneous image use. For
        // overlapping ranges, use the native feedback contract, not an LOD guess.
        if let Some(pipeline) = pipeline {
            for bound in packet.images {
                let kind = pipeline
                    .bindings
                    .iter()
                    .find(|b| b.binding == bound.binding)
                    .map(|b| b.kind);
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
                if let Some(view) = self.graphics.views.get(&view_id) {
                    validation.require(
                        kind != Some(vk::DescriptorType::STORAGE_IMAGE) || !feedback.contains(&view.image),
                        Error::Unsupported,
                        format_args!("descriptor binding={} element={} storage image={:#x} cannot use attachment-feedback layout", bound.binding, bound.element, view.image),
                    );
                    for (slot, target) in packet.colors.iter().enumerate() {
                        if let Some(target_view) =
                            target.view.and_then(|id| self.graphics.views.get(&id))
                        {
                            validation.require(!super::super::feedback::overlaps(target_view, view) || self.native_feedback_allowed(kind, view, target_view), Error::Unsupported, format_args!("descriptor binding={} element={} view={view_id:#x} attachment_feedback color[{slot}] view={:?} image={:#x} native_capability={} rule=subresource_overlap", bound.binding, bound.element, target.view, view.image, self.logical.attachment_feedback));
                        }
                    }
                    if let Some(target_view) = packet
                        .depth
                        .as_ref()
                        .and_then(|d| self.graphics.views.get(&d.view))
                    {
                        validation.require(!super::super::feedback::overlaps(target_view, view) || self.native_feedback_allowed(kind, view, target_view), Error::Unsupported, format_args!("descriptor binding={} element={} view={view_id:#x} attachment_feedback depth image={:#x} native_capability={} rule=subresource_overlap", bound.binding, bound.element, view.image, self.logical.attachment_feedback));
                    }
                } else {
                    validation.require(
                        false,
                        Error::Missing,
                        format_args!(
                            "feedback descriptor binding={} element={} view={:#x} missing",
                            bound.binding, bound.element, view_id
                        ),
                    );
                }
            }
        }
        if let Some(pipeline) = pipeline {
            Some(self.descriptor_recipe(
                pipeline,
                packet.buffers,
                packet.images,
                owner,
                limits,
                validation,
            ))
        } else {
            // Without declared kinds, buffer ranges and supplied sampler IDs
            // remain knowable; view requirements do not (SAMPLER has no view).
            for bound in packet.buffers {
                let _ = self.validate_buffer_descriptor(None, bound, limits, validation);
            }
            for bound in packet.images {
                let _ = self.validate_bound_sampler(bound, validation);
            }
            None
        }
    }
}
