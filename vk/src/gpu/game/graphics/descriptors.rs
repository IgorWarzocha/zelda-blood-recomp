use super::draw::preflight::Validation;
use super::{
    super::{BufferBinding, GameRenderer},
    DescriptorBinding, ImageBinding,
};
use crate::Error;
use ash::vk;

/// Resolved once, before descriptor pool allocation or GPU command recording.
pub(super) struct ResolvedDescriptors {
    buffers: Vec<vk::DescriptorBufferInfo>,
    images: Vec<vk::DescriptorImageInfo>,
    buffer_keys: Vec<(u32, u32, vk::DescriptorType)>,
    image_keys: Vec<(u32, u32, vk::DescriptorType)>,
    sizes: Vec<vk::DescriptorPoolSize>,
}

impl GameRenderer {
    /// Shared owning validation for compute and graphics image descriptors.
    fn validate_image_descriptor(
        &self,
        kind: vk::DescriptorType,
        bound: &ImageBinding,
        validation: &mut Validation,
    ) -> vk::DescriptorImageInfo {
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
            if let Some(view) = self.graphics.views.get(&bound.view) {
                validation.require(
                    kind == vk::DescriptorType::STORAGE_IMAGE
                        || !view
                            .aspect
                            .contains(vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL),
                    Error::Unsupported,
                    format_args!(
                        "descriptor binding={} element={} combined_depth_stencil view={:#x}",
                        bound.binding, bound.element, bound.view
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
                        bound.binding, bound.element, bound.view
                    ),
                );
                if let Some(image) = self.graphics.images.get(&view.image) {
                    validation.require(
                        kind == vk::DescriptorType::STORAGE_IMAGE || image.initialized(view),
                        Error::Missing,
                        format_args!(
                            "descriptor binding={} element={} view={:#x} uninitialized",
                            bound.binding, bound.element, bound.view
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
                        bound.binding, bound.element, bound.view
                    ),
                );
            }
        }
        if kind == vk::DescriptorType::SAMPLER || kind == vk::DescriptorType::COMBINED_IMAGE_SAMPLER
        {
            if let Some(sampler) = bound.sampler.and_then(|id| self.graphics.samplers.get(&id)) {
                info = info.sampler(*sampler);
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

    /// Called only after the dispatch/draw fence succeeds, for actual storage
    /// image bindings. Contents are guest shader output, never a host fill.
    pub(in super::super) fn storage_image_written(&mut self, view_id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let view = self.graphics.views.get(&view_id).ok_or(Error::Missing)?;
        if !view.usage.contains(vk::ImageUsageFlags::STORAGE) {
            return Err(Error::Unsupported);
        }
        let image = self
            .graphics
            .images
            .get_mut(&view.image)
            .ok_or(Error::Missing)?;
        for layer in view.base_layer..view.base_layer + view.layers {
            for level in view.base_level..view.base_level + view.levels {
                image.initialized[(layer * image.levels + level) as usize] |= view.aspect;
            }
        }
        Ok(())
    }

    pub(in super::super) fn compute_written_images(
        &mut self,
        images: &[ImageBinding],
        declared: &[DescriptorBinding],
    ) -> Result<(), Error> {
        for binding in declared
            .iter()
            .filter(|b| b.kind == vk::DescriptorType::STORAGE_IMAGE)
        {
            for element in 0..binding.count {
                let bound = images
                    .iter()
                    .find(|b| b.binding == binding.binding && b.element == element)
                    .ok_or(Error::Missing)?;
                self.storage_image_written(bound.view)?;
            }
        }
        Ok(())
    }

    pub(in super::super) fn resource_descriptors(
        &self,
        set_layout: vk::DescriptorSetLayout,
        declared: &[DescriptorBinding],
        bound_buffers: &[BufferBinding],
        bound_images: &[ImageBinding],
    ) -> Result<(vk::DescriptorPool, vk::DescriptorSet), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let limits = unsafe {
            self.loaded
                .instance()
                .get_physical_device_properties(self.adapter.physical)
        }
        .limits;
        let mut validation = Validation::default();
        let resolved = self.validate_descriptors(
            declared,
            bound_buffers,
            bound_images,
            &limits,
            &mut validation,
        );
        validation.result()?;
        self.allocate_descriptors(set_layout, resolved)
    }

    pub(super) fn validate_descriptors(
        &self,
        declared: &[DescriptorBinding],
        bound_buffers: &[BufferBinding],
        bound_images: &[ImageBinding],
        limits: &vk::PhysicalDeviceLimits,
        validation: &mut Validation,
    ) -> ResolvedDescriptors {
        let mut buffers = Vec::new();
        let mut images = Vec::new();
        let mut buffer_keys = Vec::new();
        let mut image_keys = Vec::new();
        for binding in declared {
            let is_buffer = matches!(
                binding.kind,
                vk::DescriptorType::UNIFORM_BUFFER | vk::DescriptorType::STORAGE_BUFFER
            );
            for element in 0..binding.count {
                if is_buffer {
                    let matches = bound_buffers
                        .iter()
                        .filter(|b| b.binding == binding.binding && b.element == element);
                    let count = matches.clone().count();
                    validation.require(
                        count != 0,
                        Error::Missing,
                        format_args!(
                            "descriptor binding={} element={element} missing_buffer",
                            binding.binding
                        ),
                    );
                    validation.require(count <= 1, Error::Pipeline, format_args!("descriptor binding={} element={element} duplicate_buffers count={count}", binding.binding));
                    for bound in matches {
                        if let Some(info) = self.validate_buffer_descriptor(
                            Some(binding.kind),
                            bound,
                            limits,
                            validation,
                        ) {
                            buffers.push(info);
                            buffer_keys.push((binding.binding, element, binding.kind));
                        }
                    }
                } else {
                    let matches = bound_images
                        .iter()
                        .filter(|b| b.binding == binding.binding && b.element == element);
                    let count = matches.clone().count();
                    validation.require(
                        count != 0,
                        Error::Missing,
                        format_args!(
                            "descriptor binding={} element={element} missing_image",
                            binding.binding
                        ),
                    );
                    validation.require(count <= 1, Error::Pipeline, format_args!("descriptor binding={} element={element} duplicate_images count={count}", binding.binding));
                    for bound in matches {
                        images.push(self.validate_image_descriptor(
                            binding.kind,
                            bound,
                            validation,
                        ));
                        image_keys.push((binding.binding, element, binding.kind));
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
            buffer_keys,
            image_keys,
            sizes,
        }
    }

    /// Kind-independent range/existence checks still run for extra bindings or
    /// a missing pipeline; alignment and device range limits require its kind.
    pub(super) fn validate_buffer_descriptor(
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

    pub(super) fn validate_bound_sampler(&self, bound: &ImageBinding, validation: &mut Validation) {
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

    pub(super) fn allocate_descriptors(
        &self,
        set_layout: vk::DescriptorSetLayout,
        resolved: ResolvedDescriptors,
    ) -> Result<(vk::DescriptorPool, vk::DescriptorSet), Error> {
        let ResolvedDescriptors {
            buffers,
            images,
            buffer_keys,
            image_keys,
            sizes,
        } = resolved;
        let device = &self.logical.device;
        let pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )
        }
        .map_err(|_| Error::Memory)?;
        let sets = match unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&[set_layout]),
            )
        } {
            Ok(sets) => sets,
            Err(_) => {
                unsafe { device.destroy_descriptor_pool(pool, None) };
                return Err(Error::Memory);
            }
        };
        let set = sets[0];
        let mut writes = Vec::new();
        for (&(binding, element, kind), info) in buffer_keys.iter().zip(&buffers) {
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(binding)
                    .dst_array_element(element)
                    .descriptor_type(kind)
                    .buffer_info(std::slice::from_ref(info)),
            );
        }
        for (&(binding, element, kind), info) in image_keys.iter().zip(&images) {
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(binding)
                    .dst_array_element(element)
                    .descriptor_type(kind)
                    .image_info(std::slice::from_ref(info)),
            );
        }
        unsafe { device.update_descriptor_sets(&writes, &[]) };
        Ok((pool, set))
    }
}
