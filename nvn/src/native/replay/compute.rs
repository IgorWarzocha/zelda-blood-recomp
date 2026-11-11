use super::{Error, Executor, Runtime};

#[must_use]
pub(super) enum ComputeStep {
    Recorded,
}

impl Executor {
    pub(super) fn compute(
        &mut self,
        runtime: &Runtime,
        groups: [u32; 3],
    ) -> Result<ComputeStep, Error> {
        self.compute_arguments(runtime, groups, None, None)
    }

    pub(super) fn compute_indirect(
        &mut self,
        runtime: &Runtime,
        address: u64,
    ) -> Result<ComputeStep, Error> {
        if let Some(args) = self.indirect_arguments(runtime, address, 12)? {
            super::indirect::report("compute", true, "resident-arguments");
            self.compute_arguments(runtime, [0; 3], Some(args), Some(address))
        } else {
            super::indirect::report("compute", false, "unaligned-or-noncontiguous-arguments");
            self.materialize_texture_address(runtime, address, 12)?;
            let bytes = runtime.gpu_read(address, 12)?;
            let groups = std::array::from_fn(|i| {
                u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
            });
            self.compute_arguments(runtime, groups, None, Some(address))
        }
    }

    fn compute_arguments(
        &mut self,
        runtime: &Runtime,
        groups: [u32; 3],
        indirect: Option<vk::graphics::IndirectBuffer>,
        indirect_guest: Option<u64>,
    ) -> Result<ComputeStep, Error> {
        let mut timing = super::phase_profile::Span::begin("compute", "launch-answers");
        let cpu_started = self.audit.readback_start();
        let serial = self
            .program
            .ok_or_else(|| Error::Unsupported("dispatch without compute program".into()))?;
        let program = runtime.programs.get(&serial).ok_or(Error::Object(serial))?;
        let stage = program
            .stages
            .iter()
            .find(|stage| stage.stage == shader::Stage::Compute)
            .ok_or_else(|| Error::Unsupported("bound program has no compute stage".into()))?;
        if let Some(source) = &stage.native {
            return self.native_compute(runtime, serial, source, groups, indirect, indirect_guest);
        }
        let mut answers = shader::Answers::default();
        self.texture_answers(runtime, &mut answers, 5)?;
        for (index, value) in answers.local.iter_mut().enumerate() {
            let at = 0x748 + index * 4;
            *value = u16::try_from(u32::from_le_bytes(
                stage.control[at..at + 4].try_into().unwrap(),
            ))
            .map_err(|_| Error::Argument)?;
        }
        if &stage.control[0x860..0x864] == b"DKC1" {
            answers.shared_bytes =
                u32::from_le_bytes(stage.control[0x868..0x86c].try_into().unwrap());
        }
        timing.advance("shader-resolve");
        let shader = self
            .compute_sources
            .resolve(serial, stage, &answers, &mut self.shaders)?;
        self.producer_compute_key = Some(shader.cache_key);
        self.begin_bindless_command();
        timing.advance("resource-preflight");
        let mut issues = super::preflight::Issues::default();
        self.preflight_resources(runtime, &shader, &stage.control, &stage.code, &mut issues);
        issues.finish()?;
        timing.advance("pipeline-install");
        let (id, installed_now) = self.install_compute_shader(&shader)?;
        let mut transients = Vec::new();
        let result = (|| {
            timing.advance("buffer-descriptors");
            let (bindings, written, mut fault_check) = self.descriptors(
                runtime,
                &shader,
                &stage.control,
                &stage.code,
                &mut transients,
            )?;
            timing.advance("image-descriptors");
            let images = self.image_bindings(runtime, &shader)?;
            timing.advance("launch-dimensions");
            // NVN shaders can load launch dimensions from the driver bank as
            // well as SPIR-V built-ins. Each descriptor owns a fresh transient:
            // patch only this layout's fields, never NVN2 roots at legacy +0x200.
            let dimension_offset = if shader.c0.is_some() { 4 } else { 0x200 };
            for binding in &bindings {
                if binding.element == 0
                    && shader
                        .uniform_buffers
                        .iter()
                        .any(|r| r.slot == 0 && u32::from(r.binding) == binding.binding)
                {
                    if let Some(args) = indirect {
                        self.gpu
                            .copy_buffer(
                                args.buffer,
                                args.offset,
                                binding.buffer,
                                binding.offset + dimension_offset,
                                12,
                            )
                            .map_err(Error::Renderer)?;
                    } else {
                        let bytes: Vec<_> = groups.iter().flat_map(|n| n.to_le_bytes()).collect();
                        self.gpu
                            .update_buffer(
                                binding.buffer,
                                binding.offset + dimension_offset,
                                &bytes,
                            )
                            .map_err(Error::Renderer)?;
                    }
                }
            }
            if installed_now && std::env::var("ZELDA_GPU_OPERATION_PROFILE").is_ok_and(|v| v == "1")
            {
                let key: String = shader
                    .cache_key
                    .as_bytes()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                let inputs: Vec<_> = bindings
                    .iter()
                    .map(|b| (b.binding, b.buffer, b.offset, b.size))
                    .collect();
                eprintln!(
                    "nvn.compute_profile program={id:#x} serial={serial} key={key} local={:?} bindings={inputs:?} written={written:?}",
                    answers.local
                );
            }
            timing.advance("buffer-aliases");
            self.buffer_operation_aliases(
                bindings
                    .iter()
                    .map(|b| (b.buffer, b.offset, b.size))
                    .chain(indirect.iter().map(|a| (a.buffer, a.offset, 12))),
                &written,
            )?;
            timing.advance("input-audit");
            let audit = self.audit.begin(id, || {
                format!("op=dispatch program={serial} groups={groups:?} indirect={indirect:?}")
            });
            self.audit.pair_compute(audit.is_some());
            self.audit.bindings(&bindings, &images);
            self.audit_images(runtime, &images);
            self.audit_shader(runtime, serial, &shader, &stage.control, &stage.code);
            self.audit_world_consumer(
                runtime,
                images.iter().filter(|image| {
                    shader
                        .textures
                        .iter()
                        .any(|r| u32::from(r.binding) == image.binding)
                }),
                images
                    .iter()
                    .filter(|image| {
                        shader
                            .images
                            .iter()
                            .any(|r| u32::from(r.binding) == image.binding)
                    })
                    .filter_map(|b| b.view),
                || format!("compute pipeline={id} shader={:?}", shader.cache_key),
            )?;
            self.audit_compute_image_inputs(runtime, serial, &shader, &images)?;
            if !self.reported_dispatch {
                eprintln!(
                    "nvn: first compute dispatch record pipeline={id}, groups={groups:?}, indirect={indirect:?}"
                );
            }
            let physical = self.audit.readback_start();
            self.validate_bindless_writes(&written)?;
            self.snapshot_storage_fault_inputs(
                runtime,
                &shader,
                &bindings,
                &mut fault_check,
                &mut transients,
                id,
                serial,
                groups,
                indirect,
            )?;
            timing.advance("dispatch-record");
            let dispatched = if let Some(args) = indirect {
                self.gpu
                    .dispatch_indirect_resources(id, args, &bindings, &images)
            } else {
                self.gpu.dispatch_resources(id, groups, &bindings, &images)
            }
            .map_err(Error::Renderer);
            self.audit
                .phase(audit.and(physical), "dispatch-record", dispatched.is_ok());
            dispatched?;
            let readback = self.audit.readback_start();
            self.retain_bindless();
            timing.advance("buffer-writeback");
            self.record_buffer_writes(runtime, &written)?;
            timing.advance("storage-fault-check");
            self.record_storage_fault_checks(runtime, fault_check.as_slice())?;
            if self.audit.enabled() {
                self.complete_gpu_prefix(runtime)?;
            }
            self.audit_written_buffers(runtime, &written);
            timing.advance("image-writeback");
            let result = self.image_written(runtime, &shader);
            self.audit.phase(
                audit.and(readback),
                "writeback-including-textures",
                result.is_ok(),
            );
            self.audit.phase(
                audit.and(cpu_started),
                "cpu-operation-total-including-preparation",
                result.is_ok(),
            );
            result.map(|_| ComputeStep::Recorded)
        })();
        timing.advance("transient-retirement");
        self.audit.finish_compute();
        // On GPU failure, GameRenderer retains all resources until device-idle
        // teardown. Destroying descriptors/buffers before then would race work.
        if !result
            .as_ref()
            .is_err_and(|error: &Error| error.renderer_failure())
        {
            for id in transients {
                self.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
            }
        }
        if matches!(result, Ok(ComputeStep::Recorded)) && !self.reported_dispatch {
            self.reported_dispatch = true;
            eprintln!(
                "nvn: first guest compute dispatch recorded; not completion or presentation proof"
            );
        }
        result
    }

    /// Retain real native pipelines before replay, not just translated SPIR-V.
    /// The source/host identity was validated by ShaderService::prepare_known.
    pub(super) fn prepare_compute(
        &mut self,
        warmed: Vec<shader::TranslatedShader>,
    ) -> Result<(), Error> {
        let mut compute: Vec<_> = warmed
            .into_iter()
            .filter(|shader| shader.stage == shader::Stage::Compute)
            .collect();
        // Real transition captures put the multi-second native compiles in the
        // largest compute modules. Start those first; every known job finishes.
        compute.sort_by_key(|shader| std::cmp::Reverse(shader.spirv.len()));
        let started = std::time::Instant::now();
        let mut queued = std::collections::HashSet::new();
        let mut keys = std::collections::HashMap::new();
        let mut jobs = Vec::new();
        for shader in &compute {
            if self.installed.contains_key(&shader.cache_key) || !queued.insert(shader.cache_key) {
                continue;
            }
            let id = self.id()?;
            jobs.push(vk::graphics::ComputePipelinePreparation {
                id,
                spirv: &shader.spirv,
                bindings: compute_declarations(shader)?,
                cooperative_matrix: shader.requires_cooperative_matrix,
                local_size: shader.local_size,
            });
            keys.insert(id, shader.cache_key);
            eprintln!(
                "nvn: compute pipeline queued id={id} words={} phase=preparing input={:?} key={:?}",
                shader.spirv.len(),
                shader.input_id,
                shader.cache_key
            );
        }
        eprintln!(
            "nvn: compute preparation start candidates={} independent_jobs={} order=largest-spirv-first",
            compute.len(),
            jobs.len()
        );
        self.preparation_progress("COMPUTE PIPELINES", 0, jobs.len())?;
        let screen = &mut self.preparation;
        let installed = &mut self.installed;
        let mut progress_error = None;
        let result = self.gpu.install_compute_preparation(&jobs, |gpu, id, ready, total| {
            let Some(&key) = keys.get(&id) else { progress_error = Some(Error::Argument); return false; };
            installed.insert(key, id);
            if let Some(screen) = screen.as_mut() {
                if let Err(error) = screen.show(gpu, "COMPUTE PIPELINES", ready, total) {
                    progress_error = Some(error);
                    return false;
                }
            }
            eprintln!(
                "nvn: compute preparation progress ready={ready} total={total} id={id} elapsed_ms={}",
                started.elapsed().as_millis()
            );
            true
        });
        if let Some(error) = progress_error {
            return Err(error);
        }
        result.map_err(Error::Renderer)?;
        eprintln!(
            "nvn: compute preparation complete ready={} compiled={} reused={} elapsed_ms={}; all known native compute pipelines retained",
            compute.len(),
            jobs.len(),
            compute.len() - jobs.len(),
            started.elapsed().as_millis()
        );
        Ok(())
    }

    fn install_compute_shader(
        &mut self,
        shader: &shader::TranslatedShader,
    ) -> Result<(u64, bool), Error> {
        if let Some(&id) = self.installed.get(&shader.cache_key) {
            return Ok((id, false));
        }
        let declared = compute_declarations(shader)?;
        let id = self.id()?;
        let started = std::time::Instant::now();
        eprintln!(
            "nvn: compute pipeline create id={id}, words={}, phase={} input={:?} key={:?}",
            shader.spirv.len(),
            if self.preparation.is_some() {
                "preparing"
            } else {
                "interactive"
            },
            shader.input_id,
            shader.cache_key
        );
        if shader.requires_cooperative_matrix {
            self.gpu.install_cooperative_compute_resources(
                id,
                &shader.spirv,
                &declared,
                shader.local_size,
            )
        } else {
            self.gpu
                .install_compute_resources(id, &shader.spirv, &declared)
        }
        .map_err(Error::Renderer)?;
        self.installed.insert(shader.cache_key, id);
        eprintln!(
            "nvn: compute pipeline ready id={id}, elapsed_ms={}",
            started.elapsed().as_millis()
        );
        Ok((id, true))
    }
}

fn compute_declarations(
    shader: &shader::TranslatedShader,
) -> Result<Vec<vk::graphics::DescriptorBinding>, Error> {
    use vk::graphics::api as v;
    let mut declared = vec![vk::graphics::DescriptorBinding {
        binding: 0,
        kind: v::DescriptorType::UNIFORM_BUFFER,
        count: 1,
        stages: v::ShaderStageFlags::COMPUTE,
    }];
    for (resources, kind) in [
        (&shader.uniform_buffers, v::DescriptorType::UNIFORM_BUFFER),
        (&shader.storage_buffers, v::DescriptorType::STORAGE_BUFFER),
        (&shader.textures, v::DescriptorType::COMBINED_IMAGE_SAMPLER),
        (&shader.images, v::DescriptorType::STORAGE_IMAGE),
    ] {
        for resource in resources {
            if resource.set != 0 || resource.binding == 0 {
                return Err(Error::Unsupported("compute descriptor set layout".into()));
            }
            if resource.sampler_type & 0xff == 2 {
                return Err(Error::Unsupported("compute texel buffer descriptor".into()));
            }
            let kind = if resource.separate && kind == v::DescriptorType::COMBINED_IMAGE_SAMPLER {
                v::DescriptorType::SAMPLED_IMAGE
            } else {
                kind
            };
            declared.push(vk::graphics::DescriptorBinding {
                binding: u32::from(resource.binding),
                kind,
                count: u32::from(resource.count.max(1)),
                stages: v::ShaderStageFlags::COMPUTE,
            });
        }
    }
    Ok(declared)
}
