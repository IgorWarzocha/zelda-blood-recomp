use super::index::{Elements, is_buffer};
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
        let declared = runtime::counts(self, declared, bound_images, limits, validation);
        let declared = declared.as_ref();
        // Native callers already emit complete arrays in declaration order.
        // Prove that shape without allocating element maps. Current resource
        // validity still belongs to the ordinary validators below.
        let mut buffer_index = Elements::new(declared, bound_buffers, true, |bound| {
            (bound.binding, bound.element)
        });
        let mut image_index = Elements::new(declared, bound_images, false, |bound| {
            (bound.binding, bound.element)
        });
        let mut buffers = Vec::with_capacity(bound_buffers.len());
        let mut images = Vec::with_capacity(bound_images.len());
        for binding in declared {
            for element in 0..binding.count {
                if is_buffer(binding.kind) {
                    let matches = buffer_index.next(binding.binding, element);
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
                        if let Some(info) = self.validate_buffer_descriptor(
                            Some(binding.kind),
                            bound,
                            limits,
                            validation,
                        ) {
                            buffers.push(ResolvedBuffer {
                                info,
                                slot: (binding.binding, element, binding.kind),
                                source: bound.buffer,
                                stages: binding.stages,
                            });
                        }
                    }
                } else {
                    let matches = image_index.next(binding.binding, element);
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
                        let (info, texel) = if super::super::texel::is_texel(binding.kind) {
                            let texel =
                                self.validate_texel_descriptor(binding.kind, bound, validation);
                            (vk::DescriptorImageInfo::default(), texel)
                        } else {
                            (
                                self.validate_image_descriptor(binding.kind, bound, validation),
                                vk::BufferView::null(),
                            )
                        };
                        images.push(ResolvedImage {
                            info,
                            slot: (binding.binding, element, binding.kind),
                            source: (bound.view, bound.sampler),
                            texel,
                            stages: binding.stages,
                            storage_write: bound.writes_storage(binding.kind),
                        });
                    }
                }
            }
        }
        let unchecked_buffers = if buffer_index.ordered() {
            &[][..]
        } else {
            bound_buffers
        };
        for bound in unchecked_buffers {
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
                self.validate_buffer_descriptor(
                    declaration.map(|b| b.kind),
                    bound,
                    limits,
                    validation,
                );
            }
        }
        let unchecked_images = if image_index.ordered() {
            &[][..]
        } else {
            bound_images
        };
        for bound in unchecked_images {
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
            sizes,
        }
    }
}
