//! Native typed descriptors retain the real image or same-owner texel buffer.
use super::*;

pub(in crate::native::replay) fn declarations(
    stage: n::Stage,
    images: &[n::ImageBinding],
    samplers: &[n::SamplerBinding],
) -> Vec<g::DescriptorBinding> {
    images
        .iter()
        .map(|spec| g::DescriptorBinding {
            binding: spec.binding,
            kind: match (
                spec.shape == n::ImageShape::Buffer,
                spec.kind == n::ImageKind::Storage,
            ) {
                (true, true) => v::DescriptorType::STORAGE_TEXEL_BUFFER,
                (true, false) => v::DescriptorType::UNIFORM_TEXEL_BUFFER,
                (false, true) => v::DescriptorType::STORAGE_IMAGE,
                (false, false) => v::DescriptorType::SAMPLED_IMAGE,
            },
            count: spec.count,
            stages: flags(stage),
        })
        .chain(samplers.iter().take(1).map(|spec| g::DescriptorBinding {
            binding: spec.binding,
            kind: v::DescriptorType::SAMPLER,
            count: spec.count,
            stages: flags(stage),
        }))
        .collect()
}

impl Executor {
    pub(in crate::native::replay::native_shader) fn native_image_resources(
        &mut self,
        runtime: &Runtime,
        stage: n::Stage,
        plan: Arc<Plan>,
        uses: &mut Vec<vk::NativeBufferUse>,
        buffer_writes: &mut Vec<(u64, u64, u64)>,
        memory: &mut Vec<n::MemorySpan>,
        global_access: u32,
        transients: &mut Vec<u64>,
    ) -> Result<
        (
            Vec<g::ImageBinding>,
            Vec<AttachedTexture>,
            Vec<n::ImageMapEntry>,
        ),
        Error,
    > {
        let previous = std::mem::replace(&mut self.preparing_image_consumer, true);
        let result = self.native_image_resources_inner(
            runtime,
            stage,
            plan,
            uses,
            buffer_writes,
            memory,
            global_access,
            transients,
        );
        self.preparing_image_consumer = previous;
        result
    }

    fn native_image_resources_inner(
        &mut self,
        runtime: &Runtime,
        stage: n::Stage,
        plan: Arc<Plan>,
        uses: &mut Vec<vk::NativeBufferUse>,
        buffer_writes: &mut Vec<(u64, u64, u64)>,
        memory: &mut Vec<n::MemorySpan>,
        global_access: u32,
        transients: &mut Vec<u64>,
    ) -> Result<
        (
            Vec<g::ImageBinding>,
            Vec<AttachedTexture>,
            Vec<n::ImageMapEntry>,
        ),
        Error,
    > {
        let mut images = Vec::new();
        let mut written = Vec::new();
        let mut map = Vec::new();
        self.materialize_texture_candidates(
            runtime,
            plan.specializations
                .iter()
                .zip(&plan.entries)
                .filter(|(spec, _)| spec.shape != n::ImageShape::Buffer)
                .flat_map(|(_, entries)| entries.iter())
                .filter_map(|entry| entry.attached.map(|attached| attached.serial.value())),
        )?;
        for (spec, entries) in plan.specializations.iter().zip(&plan.entries) {
            let storage = spec.kind == n::ImageKind::Storage;
            let texel = spec.shape == n::ImageShape::Buffer;
            for (element, entry) in entries.iter().enumerate() {
                let (handle, attached) = (entry.handle, entry.attached);
                let write =
                    (entry.access | if texel { global_access } else { 0 }) & n::ACCESS_WRITE != 0;
                let resource_error = |error: Error| {
                    error.context(format!(
                    "native typed image candidate stage={stage:?} binding={} element={element} handle={handle:#x} texture={attached:?} kind={:?} shape={:?} storage={storage}",
                    spec.binding, spec.kind, spec.shape,
                ))
                };
                let view = if let Some(attached) = attached {
                    if texel {
                        Some(
                            self.native_texel_view(
                                runtime,
                                attached,
                                spec,
                                entry.access,
                                stage,
                                uses,
                                buffer_writes,
                                memory,
                                global_access,
                                transients,
                            )
                            .map_err(resource_error)?,
                        )
                    } else {
                        if storage && write {
                            runtime.pending_texture_write(attached.serial.value())?;
                            self.bindless_image_write(runtime, attached)?;
                            written.push(attached);
                        }
                        Some(
                            self.native_texture_view(runtime, attached, storage, write)
                                .map_err(resource_error)?
                                .0,
                        )
                    }
                } else {
                    None
                };
                images.push(g::ImageBinding {
                    binding: spec.binding,
                    element: element as u32,
                    view,
                    sampler: None,
                    storage_write: Some(write),
                });
                map.push(n::ImageMapEntry {
                    guest_handle: handle,
                    binding: spec.binding,
                    element: element as u32,
                });
            }
        }
        if let Some(spec) = plan.samplers.first() {
            for (element, &(id, parameters)) in plan.sampler_entries.iter().enumerate() {
                let sampler = if let Some(parameters) = parameters {
                    self.native_sampler(parameters).map_err(|error| error.context(format!(
                        "native sampler candidate stage={stage:?} binding={} element={element} handle={id:#x}", spec.binding,
                    )))?
                } else {
                    self.unused_sampler(false)?
                };
                images.push(g::ImageBinding {
                    binding: spec.binding,
                    element: element as u32,
                    view: None,
                    sampler: Some(sampler),
                    storage_write: Some(false),
                });
                map.push(n::ImageMapEntry {
                    guest_handle: id,
                    binding: spec.binding,
                    element: element as u32,
                });
            }
        }
        map.sort_by_key(|entry| (entry.binding, entry.guest_handle));
        Ok((images, written, map))
    }

    #[allow(clippy::too_many_arguments)]
    fn native_texel_view(
        &mut self,
        runtime: &Runtime,
        attached: AttachedTexture,
        spec: &n::ImageBinding,
        entry_access: u32,
        stage: n::Stage,
        uses: &mut Vec<vk::NativeBufferUse>,
        written: &mut Vec<(u64, u64, u64)>,
        memory: &mut Vec<n::MemorySpan>,
        global_access: u32,
        transients: &mut Vec<u64>,
    ) -> Result<u64, Error> {
        let texture = runtime
            .textures
            .get(&attached.serial.value())
            .ok_or(Error::Object(attached.serial.value()))?;
        if texture.desc.target != 10 {
            return Err(Error::Argument);
        }
        if attached.view.is_some_and(|view| {
            (view.set_levels && (view.base_level != 0 || view.levels > 1))
                || (view.set_layers && (view.min_layer != 0 || view.layers > 1))
        }) {
            return Err(Error::Unsupported(
                "buffer texture view selects nonexistent mip/layer".into(),
            ));
        }
        let size = crate::native::texture_layout::layout(&texture.desc)
            .map_err(|error| {
                Error::Unsupported(format!("native buffer texture layout: {error:?}"))
            })?
            .size;
        let binding = self.range_with_queued_inputs(
            runtime,
            Range {
                address: texture.storage,
                size,
            },
            transients,
        )?;
        let access = entry_access | global_access;
        let write = access & n::ACCESS_WRITE != 0;
        let physical = self.native_use(binding, write, stage, uses)?;
        if global_access != 0 {
            memory.push(n::MemorySpan {
                guest: texture.storage,
                physical,
                bytes: binding.2,
                access: global_access,
            });
        }
        if write {
            written.push(binding);
        }
        let key = (
            attached.serial.value(),
            binding.0,
            binding.1,
            binding.2,
            spec.format as i32,
        );
        if let Some(&id) = self.native_texel_views.get(&key) {
            return Ok(id);
        }
        let id = self.id()?;
        self.gpu
            .create_texel_buffer_view(
                id,
                binding.0,
                binding.1,
                binding.2,
                v::Format::from_raw(spec.format as i32),
            )
            .map_err(Error::Renderer)?;
        self.native_texel_views.insert(key, id);
        Ok(id)
    }
}
