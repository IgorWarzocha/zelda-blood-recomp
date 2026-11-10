use super::super::super::pipeline::Pipeline;
use super::*;

impl GameRenderer {
    pub(super) fn preflight_bindings(
        &self,
        packet: &DrawPacket<'_>,
        pipeline: Option<&Pipeline>,
        limits: &vk::PhysicalDeviceLimits,
        validation: &mut Validation,
    ) -> Option<ResolvedDescriptors> {
        // Preserve the owning resolver's conservative whole-image feedback rule.
        // Report actual subresources below rather than imply a finer overlap test.
        if let Some(pipeline) = pipeline {
            for bound in packet.images {
                if pipeline
                    .bindings
                    .iter()
                    .any(|b| b.binding == bound.binding && b.kind == vk::DescriptorType::SAMPLER)
                {
                    continue;
                }
                if let Some(view) = self.graphics.views.get(&bound.view) {
                    for (slot, target) in packet.colors.iter().enumerate() {
                        if let Some(target_view) =
                            target.view.and_then(|id| self.graphics.views.get(&id))
                        {
                            validation.require(target_view.image != view.image, Error::Unsupported, format_args!("descriptor binding={} element={} view={:#x} attachment_feedback color[{slot}] view={:?} image={:#x} rule=whole_image", bound.binding, bound.element, bound.view, target.view, view.image));
                        }
                    }
                    if let Some(target_view) = packet
                        .depth
                        .as_ref()
                        .and_then(|d| self.graphics.views.get(&d.view))
                    {
                        validation.require(target_view.image != view.image, Error::Unsupported, format_args!("descriptor binding={} element={} view={:#x} attachment_feedback depth image={:#x} rule=whole_image", bound.binding, bound.element, bound.view, view.image));
                    }
                } else {
                    validation.require(
                        false,
                        Error::Missing,
                        format_args!(
                            "feedback descriptor binding={} element={} view={:#x} missing",
                            bound.binding, bound.element, bound.view
                        ),
                    );
                }
            }
        }
        if let Some(pipeline) = pipeline {
            Some(self.validate_descriptors(
                &pipeline.bindings,
                packet.buffers,
                packet.images,
                limits,
                validation,
            ))
        } else {
            // Without declared kinds, buffer ranges and supplied sampler IDs
            // remain knowable; view requirements do not (SAMPLER has no view).
            for bound in packet.buffers {
                self.validate_buffer_descriptor(None, bound, limits, validation);
            }
            for bound in packet.images {
                self.validate_bound_sampler(bound, validation);
            }
            None
        }
    }
}
