//! Native typed descriptors retain the real image or same-owner texel buffer.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::image_receipt::{Reason, Scope};

pub(in crate::native::replay) fn declarations(
    stage: n::Stage,
    images: &[n::ImageBinding],
    samplers: &[n::SamplerBinding],
    runtime_sampled_images: bool,
) -> Vec<g::DescriptorBinding> {
    let directory = images
        .iter()
        .any(|image| image.runtime_array(runtime_sampled_images));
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
            count: if spec.runtime_array(runtime_sampled_images) {
                0
            } else {
                spec.count
            },
            stages: flags(stage),
        })
        .chain(samplers.iter().take(1).map(|spec| g::DescriptorBinding {
            binding: spec.binding,
            kind: v::DescriptorType::SAMPLER,
            count: if spec.runtime_array(directory) {
                0
            } else {
                spec.count
            },
            stages: flags(stage),
        }))
        .collect()
}

impl Executor {
    pub(in crate::native::replay::native_shader) fn native_image_resources(
        &mut self,
        runtime: &DeviceSession,
        stage: n::Stage,
        source: [u8; 32],
        recovery: Reason,
        plan: &Plan,
        uses: &mut Vec<vk::NativeBufferUse>,
        buffer_writes: &mut Vec<(u64, u64, u64)>,
        memory: &mut Vec<n::MemorySpan>,
        global_access: u32,
        transients: &mut Vec<u64>,
    ) -> Result<(g::ImageBindings, Vec<AttachedTexture>), Error> {
        if plan.declarations.is_empty() {
            schedule::empty_resources();
            return Ok((plan.rows().bindings.clone(), Vec::new()));
        }
        let previous = std::mem::replace(&mut self.preparing_image_consumer, true);
        let receipt = Scope::begin();
        let result = self.native_image_resources_inner(
            runtime,
            stage,
            plan,
            uses,
            buffer_writes,
            memory,
            global_access,
            transients,
            receipt.as_ref(),
        );
        self.preparing_image_consumer = previous;
        if result.is_ok() && !plan.schedule.images().is_empty() {
            self.operation_textures.deferred_images.prepared_stage();
        }
        if let Some(receipt) = receipt {
            receipt.report(
                self.command_cursor,
                source,
                stage,
                recovery,
                plan.schedule.images().len(),
                result.is_ok(),
            );
        }
        result
    }

    fn native_image_resources_inner(
        &mut self,
        runtime: &DeviceSession,
        stage: n::Stage,
        plan: &Plan,
        uses: &mut Vec<vk::NativeBufferUse>,
        buffer_writes: &mut Vec<(u64, u64, u64)>,
        memory: &mut Vec<n::MemorySpan>,
        global_access: u32,
        transients: &mut Vec<u64>,
        receipt: Option<&Scope>,
    ) -> Result<(g::ImageBindings, Vec<AttachedTexture>), Error> {
        let mut timing = super::super::super::phase_profile::Span::begin(
            "native-image-resources",
            "source-visibility",
        );
        let previous = plan.rows();
        let retain = self.retained_image_sources_enabled(runtime);
        let mut live = self.live_image_source_candidates(runtime, plan, &previous)?;
        if live.is_empty()
            && !plan.schedule.images().is_empty()
            && plan.schedule.protected().len() == plan.schedule.images().len()
        {
            if let Some(used) = self.close_complete_image_table(runtime, plan, &previous) {
                self.expired_image_preflight(plan, &live);
                used.report(0, plan.schedule.images().len(), true);
                return Ok((previous.bindings.clone(), Vec::new()));
            }
            live = self.live_image_source_candidates(runtime, plan, &previous)?;
        }
        let expired = self.expired_image_preflight(plan, &live);
        if stage == n::Stage::Compute || expired {
            self.prepare_texture_source_visibility(runtime, live.iter().copied())?;
        }
        timing.advance("canonical-consumers");
        if !live.is_empty()
            && (stage == n::Stage::Compute || !self.operation_textures.deferred_images.covers(plan))
        {
            self.materialize_texture_candidates(runtime, &live)?;
        }
        let mut next = if retain {
            previous.clone()
        } else {
            Arc::default()
        };
        let program = plan.resource_program();
        let linked = !previous.bindings.is_empty();
        let mut images = previous.bindings.relocate(|| plan.unlinked_table());
        let mut written = Vec::new();
        let mut live_rows = 0;
        let mut used = retained::Used::default();
        timing.advance("view-groups");
        for &draw_stream::Slot {
            index: at,
            group,
            element,
        } in program.slots()
        {
            let spec = &plan.specializations()[group];
            let entry = &plan.image_entries(group)[element];
            let storage = spec.kind == n::ImageKind::Storage;
            let texel = spec.shape == n::ImageShape::Buffer;
            let (handle, attached) = (entry.handle, entry.attached);
            let reusable = attached.filter(|attached| {
                retain
                    && !plan
                        .schedule
                        .sample_rows(attached.serial.value())
                        .is_empty()
            });
            if let Some(attached) = reusable
                && self.use_retained_image_row(
                    runtime,
                    &previous,
                    at,
                    attached.serial.value(),
                    &mut used,
                )
            {
                continue;
            }
            live_rows += u64::from(attached.is_some());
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
                        written.push(attached);
                    }
                    if let Some(receipt) = receipt {
                        receipt.view(attached.serial.value(), entry.origins);
                    }
                    let view = self.native_texture_view(runtime, attached, storage, write);
                    if let Some(receipt) = receipt {
                        receipt.end_view();
                    }
                    let id = view.map_err(resource_error)?.0;
                    if reusable.is_some() {
                        let serial = attached.serial.value();
                        let proof = self.retain_texture_source(runtime, serial)?;
                        if let Some(proof) = &proof {
                            self.keep_retained_sampled_source(serial, proof);
                        }
                        retained::Rows::remember(&mut next, at, proof);
                    }
                    Some(id)
                }
            } else {
                None
            };
            images.set(
                at,
                g::ImageBinding {
                    binding: spec.binding,
                    element: element as u32,
                    view,
                    sampler: None,
                    storage_write: Some(write),
                },
            );
        }
        timing.advance("samplers");
        if !linked && let Some(spec) = plan.samplers().first() {
            for (element, &(id, parameters)) in plan.sampler_entries().iter().enumerate() {
                let sampler = if let Some(parameters) = parameters {
                    self.native_sampler(parameters).map_err(|error| error.context(format!(
                        "native sampler candidate stage={stage:?} binding={} element={element} handle={id:#x}", spec.binding,
                    )))?
                } else {
                    self.unused_sampler(false)?
                };
                images.set(
                    program.width() + element,
                    g::ImageBinding {
                        binding: spec.binding,
                        element: element as u32,
                        view: None,
                        sampler: Some(sampler),
                        storage_write: Some(false),
                    },
                );
            }
        }
        let images = images.finish();
        if linked {
            self.note_stream_relocations(images.len() - program.slots().len());
        }
        let same_binding_owner = images.as_ptr() == previous.bindings.as_ptr();
        if !same_binding_owner || !retain {
            Arc::make_mut(&mut next).bindings = images.clone();
        }
        if !Arc::ptr_eq(&previous, &next) {
            plan.publish_rows(next);
        }
        used.report(
            live_rows,
            plan.schedule.images().len() - live.len(),
            same_binding_owner,
        );
        Ok((images, written))
    }

    #[allow(clippy::too_many_arguments)]
    fn native_texel_view(
        &mut self,
        runtime: &DeviceSession,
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
            .shared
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
        let size = texture.layout.size;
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
