//! Sampler/view qualification belongs to the original captured descriptor inputs.
use super::*;
use nvn::abi as vk;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct Requirement {
    options: nvn::SamplerOptions,
    border: vk::BorderColor,
    format: vk::Format,
    aspects: vk::ImageAspectFlags,
    swizzled: bool,
    stages: vk::ShaderStageFlags,
}

impl Descriptors<CheckedView> {
    pub(super) fn capture_sampler_uses(
        &mut self,
        analysis: &n::Analysis,
        words: &[Option<u32>],
    ) -> Result<(), BootFault> {
        let Some((_, rows)) = &self.samplers else {
            return Ok(());
        };
        if !rows.entries.values().any(|p| {
            p[7] != 0
                || (p[2..5].iter().any(|m| matches!(m, 0 | 2 | 4 | 5))
                    && p[24..40].iter().any(|&b| b != 0))
        }) {
            return Ok(());
        }
        let mut seen = std::collections::HashSet::new();
        let stages = super::super::graphics::stage_flags(analysis.program.stage);
        for (usage, word) in analysis.images.iter().zip(words) {
            if !consumes_sampler(*usage) {
                continue;
            }
            for group in self
                .images
                .iter()
                .filter(|g| g.declaration.instructions.contains(&usage.instruction))
            {
                let integer = group.declaration.component != n::Scalar::Float;
                for (&id, params) in &rows.entries {
                    if word.is_some_and(|word| word >> 20 != id) {
                        continue;
                    }
                    let (info, options) = super::super::sampler::native(params, integer)?;
                    if options.custom_border.is_none()
                        && options.reduction == vk::SamplerReductionMode::WEIGHTED_AVERAGE
                        && !matches!(
                            info.border_color,
                            vk::BorderColor::FLOAT_OPAQUE_BLACK | vk::BorderColor::INT_OPAQUE_BLACK
                        )
                    {
                        continue;
                    }
                    for (&image_id, (view, _)) in group.elements.iter() {
                        if word.is_some_and(|word| word & TIC_MASK != image_id) {
                            continue;
                        }
                        let CheckedView::Image(image) = view else {
                            continue;
                        };
                        let view = image.info();
                        let swizzled = view
                            .swizzle
                            .into_iter()
                            .zip([
                                vk::ComponentSwizzle::R,
                                vk::ComponentSwizzle::G,
                                vk::ComponentSwizzle::B,
                                vk::ComponentSwizzle::A,
                            ])
                            .any(|(actual, identity)| {
                                actual != vk::ComponentSwizzle::IDENTITY && actual != identity
                            });
                        seen.insert(Requirement {
                            options,
                            border: info.border_color,
                            format: view.format,
                            aspects: view.aspects,
                            swizzled,
                            stages,
                        });
                    }
                }
            }
        }
        self.sampler_uses = seen.into_iter().collect();
        Ok(())
    }

    pub(in crate::graphics::guest_shaders) fn qualify_sampler_uses(
        &self,
        device: &nvn::Preparation,
    ) -> Result<(), BootFault> {
        for usage in &self.sampler_uses {
            device
                .sampler_view_supported(
                    usage.options,
                    usage.border,
                    usage.format,
                    usage.aspects,
                    usage.swizzled,
                    usage.stages,
                )
                .map_err(fault)?;
        }
        Ok(())
    }
}
