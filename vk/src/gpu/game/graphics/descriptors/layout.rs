use super::index::{Elements, is_buffer};
use super::*;

impl GameRenderer {
    pub(in super::super) fn validate_descriptors(
        &self,
        declared: &[DescriptorBinding],
        bound_buffers: &[BufferBinding],
        bound_images: &[ImageBinding],
        limits: &vk::PhysicalDeviceLimits,
        heap: bool,
        validation: &mut Validation,
    ) -> ResolvedDescriptors {
        let declared = runtime::counts(self, declared, bound_images, limits, validation);
        let declared = declared.as_ref();
        // Pipeline/Program admission already proved declarations unique.
        // Validate complete arrays while matching their order; refine to an
        // indexed match only when the supplied slots differ.
        let mut buffers = Vec::with_capacity(bound_buffers.len());
        let mut images = Vec::with_capacity(bound_images.len());
        let checkpoint = validation.checkpoint();
        let ordered_hit = {
            let mut buffer_index =
                Elements::ordered(bound_buffers, |bound| (bound.binding, bound.element));
            let mut image_index =
                Elements::ordered(bound_images, |bound| (bound.binding, bound.element));
            let matched = self.match_descriptors(
                declared,
                &mut buffer_index,
                &mut image_index,
                &mut buffers,
                &mut images,
                bound_buffers,
                bound_images,
                limits,
                heap,
                validation,
                false,
            );
            matched && buffer_index.accepted() && image_index.accepted()
        };
        if !ordered_hit {
            validation.restore(checkpoint);
            buffers.clear();
            images.clear();
            let mut buffer_index =
                Elements::indexed(bound_buffers, |bound| (bound.binding, bound.element));
            let mut image_index =
                Elements::indexed(bound_images, |bound| (bound.binding, bound.element));
            self.match_descriptors(
                declared,
                &mut buffer_index,
                &mut image_index,
                &mut buffers,
                &mut images,
                bound_buffers,
                bound_images,
                limits,
                heap,
                validation,
                true,
            );
        }
        let mut sizes: Vec<vk::DescriptorPoolSize> = Vec::new();
        for b in declared {
            if let Some(size) = sizes.iter_mut().find(|s| s.ty == b.kind) {
                if let Some(count) = size.descriptor_count.checked_add(b.count) {
                    size.descriptor_count = count;
                } else {
                    validation.require(
                        false,
                        Error::Memory,
                        format_args!("descriptor pool kind={:?} count_overflow", b.kind),
                    );
                }
            } else {
                sizes.push(
                    vk::DescriptorPoolSize::default()
                        .ty(b.kind)
                        .descriptor_count(b.count),
                );
            }
        }
        ResolvedDescriptors {
            buffers: buffers.into(),
            images: images.into(),
            sizes: sizes.into(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn match_descriptors(
        &self,
        declared: &[DescriptorBinding],
        buffer_index: &mut Elements<BufferBinding>,
        image_index: &mut Elements<ImageBinding>,
        buffers: &mut Vec<ResolvedBuffer>,
        images: &mut Vec<ResolvedImage>,
        bound_buffers: &[BufferBinding],
        bound_images: &[ImageBinding],
        limits: &vk::PhysicalDeviceLimits,
        heap: bool,
        validation: &mut Validation,
        report_extras: bool,
    ) -> bool {
        for binding in declared {
            for element in 0..binding.count {
                if is_buffer(binding.kind) {
                    let Ok(matches) = buffer_index.next(binding.binding, element) else {
                        return false;
                    };
                    let count = matches.map_or(0, |v| v.1);
                    validation.require(
                        count != 0,
                        Error::Missing,
                        format_args!(
                            "descriptor binding={} element={element} missing_buffer",
                            binding.binding
                        ),
                    );
                    validation.require(count <= 1, Error::Pipeline, format_args!("descriptor binding={} element={element} duplicate_buffers count={count}", binding.binding));
                    if let Some((bound, _)) = matches {
                        if let Some(buffer) = self.validate_buffer_descriptor(
                            Some(binding.kind),
                            bound,
                            limits,
                            validation,
                        ) {
                            buffers.push(ResolvedBuffer {
                                info: vk::DescriptorBufferInfo::default()
                                    .buffer(buffer.buffer)
                                    .offset(bound.offset)
                                    .range(bound.size),
                                slot: (binding.binding, element, binding.kind),
                                source: bound.buffer,
                                stages: binding.stages,
                                identity: buffer.identity,
                                heap_address: (heap && validation.result().is_ok())
                                    .then(|| buffer.device_address(&self.logical.device))
                                    .filter(|&base| base != 0)
                                    .and_then(|base| base.checked_add(bound.offset)),
                            });
                        }
                    }
                } else {
                    let Ok(matches) = image_index.next(binding.binding, element) else {
                        return false;
                    };
                    let count = matches.map_or(0, |v| v.1);
                    validation.require(
                        count != 0,
                        Error::Missing,
                        format_args!(
                            "descriptor binding={} element={element} missing_image",
                            binding.binding
                        ),
                    );
                    validation.require(count <= 1, Error::Pipeline, format_args!("descriptor binding={} element={element} duplicate_images count={count}", binding.binding));
                    if let Some((bound, _)) = matches {
                        let mut image =
                            self.validate_image_descriptor(binding.kind, bound, validation);
                        image.stages = binding.stages;
                        images.push(image);
                    }
                }
            }
        }
        if !report_extras {
            return true;
        }
        for bound in bound_buffers {
            let declaration = declared
                .iter()
                .find(|b| b.binding == bound.binding && is_buffer(b.kind));
            let declared_element = declaration.is_some_and(|b| bound.element < b.count);
            validation.require(
                declared_element,
                Error::Pipeline,
                format_args!(
                    "descriptor binding={} element={} undeclared_buffer_or_wrong_kind",
                    bound.binding, bound.element
                ),
            );
            if !declared_element {
                let _ = self.validate_buffer_descriptor(
                    declaration.map(|b| b.kind),
                    bound,
                    limits,
                    validation,
                );
            }
        }
        for bound in bound_images {
            let declaration = declared
                .iter()
                .find(|b| b.binding == bound.binding && !is_buffer(b.kind));
            let declared_element = declaration.is_some_and(|b| bound.element < b.count);
            validation.require(
                declared_element,
                Error::Pipeline,
                format_args!(
                    "descriptor binding={} element={} undeclared_image_or_wrong_kind",
                    bound.binding, bound.element
                ),
            );
            if !declared_element {
                if let Some(declaration) = declaration {
                    let _ = self.validate_image_descriptor(declaration.kind, bound, validation);
                } else {
                    let _ = self.validate_bound_sampler(bound, validation);
                }
            }
        }
        true
    }
}
