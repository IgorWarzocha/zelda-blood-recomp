use super::*;

impl GameRenderer {
    pub(in super::super) fn validate_descriptors(
        &self,
        declared: &[DescriptorBinding],
        bound_buffers: &[BufferBinding],
        bound_images: &[ImageBinding],
        limits: &vk::PhysicalDeviceLimits,
        validation: &mut Validation,
    ) -> ResolvedDescriptors {
        // Runtime sampled-image arrays can contain thousands of elements.
        // Index each supplied element once rather than rescanning the whole
        // descriptor array for every declaration element. Duplicates still fail.
        let mut buffer_index = std::collections::HashMap::new();
        for bound in bound_buffers {
            let entry = buffer_index
                .entry((bound.binding, bound.element))
                .or_insert((bound, 0usize));
            entry.1 += 1;
        }
        let mut image_index = std::collections::HashMap::new();
        for bound in bound_images {
            let entry = image_index
                .entry((bound.binding, bound.element))
                .or_insert((bound, 0usize));
            entry.1 += 1;
        }
        let mut buffers = Vec::new();
        let mut images = Vec::new();
        let mut texels = Vec::new();
        let mut buffer_keys = Vec::new();
        let mut buffer_sources = Vec::new();
        let mut image_keys = Vec::new();
        let mut image_sources = Vec::new();
        for binding in declared {
            let is_buffer = matches!(
                binding.kind,
                vk::DescriptorType::UNIFORM_BUFFER | vk::DescriptorType::STORAGE_BUFFER
            );
            for element in 0..binding.count {
                if is_buffer {
                    let matches = buffer_index.get(&(binding.binding, element));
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
                    if let Some(&(bound, _)) = matches {
                        if let Some(info) = self.validate_buffer_descriptor(
                            Some(binding.kind),
                            bound,
                            limits,
                            validation,
                        ) {
                            buffers.push(info);
                            buffer_keys.push((binding.binding, element, binding.kind));
                            buffer_sources.push(bound.buffer);
                        }
                    }
                } else {
                    let matches = image_index.get(&(binding.binding, element));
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
                    if let Some(&(bound, _)) = matches {
                        if super::super::texel::is_texel(binding.kind) {
                            texels.push(self.validate_texel_descriptor(
                                binding.kind,
                                bound,
                                validation,
                            ));
                            images.push(vk::DescriptorImageInfo::default());
                        } else {
                            texels.push(vk::BufferView::null());
                            images.push(self.validate_image_descriptor(
                                binding.kind,
                                bound,
                                validation,
                            ));
                        }
                        image_keys.push((binding.binding, element, binding.kind));
                        image_sources.push((bound.view, bound.sampler));
                    }
                }
            }
        }
        for bound in bound_buffers {
            let declaration = declared.iter().find(|b| {
                b.binding == bound.binding
                    && matches!(
                        b.kind,
                        vk::DescriptorType::UNIFORM_BUFFER | vk::DescriptorType::STORAGE_BUFFER
                    )
            });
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
                self.validate_buffer_descriptor(
                    declaration.map(|b| b.kind),
                    bound,
                    limits,
                    validation,
                );
            }
        }
        for bound in bound_images {
            let declaration = declared.iter().find(|b| {
                b.binding == bound.binding
                    && !matches!(
                        b.kind,
                        vk::DescriptorType::UNIFORM_BUFFER | vk::DescriptorType::STORAGE_BUFFER
                    )
            });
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
                    self.validate_bound_sampler(bound, validation);
                }
            }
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
            buffers,
            images,
            texels,
            buffer_keys,
            buffer_sources,
            image_keys,
            image_sources,
            sizes,
        }
    }
}
