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
        let shader = self
            .compute_sources
            .resolve(serial, stage, &answers, &mut self.shaders)?;
        let mut issues = super::preflight::Issues::default();
        self.preflight_resources(runtime, &shader, &stage.control, &stage.code, &mut issues);
        issues.finish()?;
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
                let kind = if resource.separate && kind == v::DescriptorType::COMBINED_IMAGE_SAMPLER
                {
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
        let (id, installed_now) = if let Some(&id) = self.installed.get(&shader.cache_key) {
            (id, false)
        } else {
            let id = self.id()?;
            let started = std::time::Instant::now();
            eprintln!(
                "nvn: compute pipeline create id={id}, words={}",
                shader.spirv.len()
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
            (id, true)
        };
        let mut transients = Vec::new();
        let result = (|| {
            let (bindings, written) = self.descriptors(
                runtime,
                &shader,
                &stage.control,
                &stage.code,
                &mut transients,
            )?;
            let images = self.image_bindings(runtime, &shader)?;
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
            self.buffer_operation_aliases(
                bindings.iter().map(|b| (b.buffer, b.offset, b.size)),
                &written,
            )?;
            let audit = self.audit.begin(id, || {
                format!("op=dispatch program={serial} groups={groups:?}")
            });
            self.audit.pair_compute(audit.is_some());
            self.audit.bindings(&bindings, &images);
            self.audit_images(runtime, &images);
            self.audit_shader(runtime, serial, &shader, &stage.control, &stage.code);
            self.audit_compute_image_inputs(runtime, serial, &shader, &images)?;
            if !self.reported_dispatch {
                eprintln!("nvn: first compute dispatch record pipeline={id}, groups={groups:?}");
            }
            let physical = self.audit.readback_start();
            let dispatched = self
                .gpu
                .dispatch_resources(id, groups, &bindings, &images)
                .map_err(Error::Renderer);
            self.audit
                .phase(audit.and(physical), "dispatch-record", dispatched.is_ok());
            dispatched?;
            let readback = self.audit.readback_start();
            self.record_buffer_writes(runtime, &written)?;
            if self.audit.enabled() {
                self.complete_gpu_prefix(runtime)?;
            }
            self.audit_written_buffers(runtime, &written);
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
}
