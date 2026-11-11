use super::*;

impl GameRenderer {
    /// Shared owning validation for compute and graphics image descriptors.
    pub(super) fn validate_image_descriptor(
        &self,
        kind: vk::DescriptorType,
        bound: &ImageBinding,
        validation: &mut Validation,
    ) -> vk::DescriptorImageInfo {
        if super::super::texel::is_texel(kind) {
            self.validate_texel_descriptor(kind, bound, validation);
            return vk::DescriptorImageInfo::default();
        }
        validation.require(
            matches!(
                kind,
                vk::DescriptorType::SAMPLER
                    | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
                    | vk::DescriptorType::SAMPLED_IMAGE
                    | vk::DescriptorType::STORAGE_IMAGE
            ),
            Error::Unsupported,
            format_args!(
                "descriptor binding={} element={} unsupported_kind={kind:?}",
                bound.binding, bound.element
            ),
        );
        self.validate_bound_sampler(bound, validation);
        let mut info = vk::DescriptorImageInfo::default().image_layout(vk::ImageLayout::GENERAL);
        if kind != vk::DescriptorType::SAMPLER {
            if let Some(view_id) = bound.view {
                if let Some(view) = self.graphics.views.get(&view_id) {
                    validation.require(
                        kind == vk::DescriptorType::STORAGE_IMAGE
                            || !view.aspect.contains(
                                vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL,
                            ),
                        Error::Unsupported,
                        format_args!(
                            "descriptor binding={} element={} combined_depth_stencil view={:#x}",
                            bound.binding, bound.element, view_id
                        ),
                    );
                    let usage = if kind == vk::DescriptorType::STORAGE_IMAGE {
                        vk::ImageUsageFlags::STORAGE
                    } else {
                        vk::ImageUsageFlags::SAMPLED
                    };
                    validation.require(
                        view.usage.contains(usage),
                        Error::Unsupported,
                        format_args!(
                            "descriptor binding={} element={} view={:#x} required_usage={usage:?}",
                            bound.binding, bound.element, view_id
                        ),
                    );
                    if let Some(image) = self.graphics.images.get(&view.image) {
                        validation.require(
                            kind == vk::DescriptorType::STORAGE_IMAGE || image.initialized(view),
                            Error::Missing,
                            format_args!(
                                "descriptor binding={} element={} view={:#x} uninitialized",
                                bound.binding, bound.element, view_id
                            ),
                        );
                    } else {
                        validation.require(
                            false,
                            Error::Missing,
                            format_args!(
                                "descriptor binding={} element={} image={:#x} missing",
                                bound.binding, bound.element, view.image
                            ),
                        );
                    }
                    info = info.image_view(view.handle);
                } else {
                    validation.require(
                        false,
                        Error::Missing,
                        format_args!(
                            "descriptor binding={} element={} view={:#x} missing",
                            bound.binding, bound.element, view_id
                        ),
                    );
                }
            } else {
                validation.require(
                    self.logical.null_descriptor && matches!(kind,
                        vk::DescriptorType::SAMPLED_IMAGE | vk::DescriptorType::COMBINED_IMAGE_SAMPLER),
                    Error::Unsupported,
                    format_args!("descriptor binding={} element={} explicit null image requires native nullDescriptor and a sampled-image kind; kind={kind:?} supported={}", bound.binding, bound.element, self.logical.null_descriptor),
                );
            }
        }
        if kind == vk::DescriptorType::SAMPLER || kind == vk::DescriptorType::COMBINED_IMAGE_SAMPLER
        {
            if let Some(sampler) = bound.sampler.and_then(|id| self.graphics.samplers.get(&id)) {
                info = info.sampler(sampler.handle);
            } else if bound.sampler.is_none() {
                validation.require(
                    false,
                    Error::Missing,
                    format_args!(
                        "descriptor binding={} element={} sampler_not_bound",
                        bound.binding, bound.element
                    ),
                );
            }
        } else if bound.sampler.is_some() {
            validation.require(
                false,
                Error::Pipeline,
                format_args!(
                    "descriptor binding={} element={} unexpected_sampler={:?}",
                    bound.binding, bound.element, bound.sampler
                ),
            );
        }
        info
    }

    /// Kind-independent range/existence checks still run for extra bindings or
    /// a missing pipeline; alignment and device range limits require its kind.
    pub(in super::super) fn validate_buffer_descriptor(
        &self,
        kind: Option<vk::DescriptorType>,
        bound: &BufferBinding,
        limits: &vk::PhysicalDeviceLimits,
        validation: &mut Validation,
    ) -> Option<vk::DescriptorBufferInfo> {
        validation.require(
            bound.size != 0,
            Error::Memory,
            format_args!(
                "descriptor binding={} element={} buffer={:#x} zero_range",
                bound.binding, bound.element, bound.buffer
            ),
        );
        if let Some(kind) = kind {
            let (alignment, max) = if kind == vk::DescriptorType::UNIFORM_BUFFER {
                (
                    limits.min_uniform_buffer_offset_alignment,
                    u64::from(limits.max_uniform_buffer_range),
                )
            } else {
                (
                    limits.min_storage_buffer_offset_alignment,
                    u64::from(limits.max_storage_buffer_range),
                )
            };
            validation.require(
                bound.size <= max,
                Error::Memory,
                format_args!(
                    "descriptor binding={} element={} buffer={:#x} range_limit max={max}",
                    bound.binding, bound.element, bound.buffer
                ),
            );
            validation.require(bound.offset % alignment.max(1) == 0, Error::Memory, format_args!("descriptor binding={} element={} buffer={:#x} offset_alignment alignment={alignment}", bound.binding, bound.element, bound.buffer));
        }
        let Some(buffer) = self.buffers.get(&bound.buffer) else {
            validation.require(
                false,
                Error::Missing,
                format_args!(
                    "descriptor binding={} element={} buffer={:#x} missing",
                    bound.binding, bound.element, bound.buffer
                ),
            );
            return None;
        };
        validation.require(
            bound
                .offset
                .checked_add(bound.size)
                .is_some_and(|n| n <= buffer.size),
            Error::Memory,
            format_args!(
                "descriptor binding={} element={} buffer={:#x} range_outside_buffer size={}",
                bound.binding, bound.element, bound.buffer, buffer.size
            ),
        );
        Some(
            vk::DescriptorBufferInfo::default()
                .buffer(buffer.buffer)
                .offset(bound.offset)
                .range(bound.size),
        )
    }

    pub(in super::super) fn validate_bound_sampler(
        &self,
        bound: &ImageBinding,
        validation: &mut Validation,
    ) {
        if let Some(id) = bound.sampler {
            validation.require(
                self.graphics.samplers.contains_key(&id),
                Error::Missing,
                format_args!(
                    "descriptor binding={} element={} sampler={id:#x} missing",
                    bound.binding, bound.element
                ),
            );
        }
    }
}
