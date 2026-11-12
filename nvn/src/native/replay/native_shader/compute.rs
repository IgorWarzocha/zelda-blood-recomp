use super::*;
use crate::native::replay::compute::ComputeStep;

pub(in crate::native::replay) fn key(
    artifact: &n::Artifact,
    declarations: &[g::DescriptorBinding],
    caps: vk::NativeCapabilities,
) -> pipeline::Key {
    pipeline::compute_key(artifact, Arc::from(declarations), caps)
}

impl Executor {
    pub(in crate::native::replay) fn native_compute(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        source: &n::Source,
        groups: [u32; 3],
        indirect: Option<g::IndirectBuffer>,
        indirect_guest: Option<u64>,
    ) -> Result<ComputeStep, Error> {
        let mut transients = Vec::new();
        let result = (|| {
            let mut shader = self.prepare_native_shader(
                runtime,
                serial,
                source,
                n::Specialization::default(),
                &mut transients,
            )?;
            if shader.artifact.stage != n::Stage::Compute {
                return Err(Error::Argument);
            }
            shader
                .fault
                .native_launch(self, runtime, groups, indirect, indirect_guest)?;
            let base = shader.compute_key.as_ref().ok_or(Error::Argument)?;
            self.native_pipelines.poll_variants(&mut self.gpu)?;
            let mut options = pipeline::compute_options(self.gpu.native_capabilities());
            options.specialization = self
                .native_pipelines
                .specialize(base, Arc::from([shader.state_specialization.clone()]))?;
            let key = base
                .clone()
                .with_specialization(options.specialization.clone());
            let id = if let Some(&id) = self.native_pipelines.get(&key) {
                id
            } else {
                let generic = if let Some(&id) = self.native_pipelines.get(base) {
                    id
                } else {
                    let id = self.id()?;
                    eprintln!(
                        "nvn: REQUIRED exact generic compute pipeline create id={id} prepared_exact_key=false source={:02x?} words={} local={:?}",
                        shader.identity,
                        shader.artifact.spirv.len(),
                        shader.artifact.local_size
                    );
                    let generic_options = pipeline::compute_options(self.gpu.native_capabilities());
                    self.gpu
                        .install_native_compute(
                            id,
                            &shader.artifact.spirv,
                            &shader.declarations,
                            generic_options,
                        )
                        .map_err(Error::Renderer)?;
                    self.native_compute_recipes
                        .record(shader.identity, &shader.specialization)?;
                    self.native_pipelines.insert(base.clone(), id);
                    self.native_pipeline_counts[0] += 1;
                    eprintln!(
                        "nvn: direct Ampere compute pipeline ready id={id} source={:02x?} local={:?}; original instructions, resident resource roots",
                        shader.identity, shader.artifact.local_size
                    );
                    id
                };
                if let Some(permit) = self.native_pipelines.reserve_variant(&mut self.gpu, &key)? {
                    let id = self.id()?;
                    self.native_pipelines.submit_variant(
                        permit,
                        key,
                        pipeline::VariantJob::Compute {
                            id,
                            artifact: shader.artifact.clone(),
                            bindings: shader.declarations.clone(),
                            options,
                        },
                    )?;
                }
                generic
            };
            if let Some((buffer, offset, _)) = shader.driver {
                if let Some(args) = indirect {
                    self.gpu
                        .copy_buffer(args.buffer, args.offset, buffer, offset + 4, 12)
                        .map_err(Error::Renderer)?;
                } else {
                    self.gpu
                        .update_buffer(buffer, offset + 4, &bytes(groups))
                        .map_err(Error::Renderer)?;
                }
            }
            self.buffer_operation_aliases(
                shader
                    .uses
                    .iter()
                    .map(|u| (u.buffer, u.offset, u.size))
                    .chain(indirect.iter().map(|a| (a.buffer, a.offset, 12))),
                &shader.written,
            )?;
            let mut roots = [0; n::STAGE_COUNT];
            roots[n::Stage::Compute.native_index()] = shader.root;
            self.begin_visual_compute_capture(runtime, &shader, id, groups, indirect)?;
            self.gpu
                .dispatch_native_resources(
                    id,
                    groups,
                    indirect,
                    &roots,
                    &shader.uses,
                    &[],
                    &shader.images,
                )
                .map_err(Error::Renderer)?;
            self.complete_visual_capture_operation(id, &shader.image_writes)?;
            self.producer_native_sources = vec![(n::Stage::Compute, shader.identity)];
            self.capture_native_pipeline(
                runtime,
                id,
                std::slice::from_ref(&shader),
                &shader.images,
                &shader.image_writes,
            );
            self.record_buffer_writes(runtime, &shader.written)?;
            self.record_storage_fault_checks(runtime, &[shader.fault])?;
            for attached in shader.image_writes {
                self.texture_written(runtime, attached)?;
            }
            if !self.reported_dispatch {
                self.reported_dispatch = true;
                eprintln!(
                    "nvn: first original Ampere compute dispatch recorded; physical fault verdict gates canonical publication"
                );
            }
            Ok(ComputeStep::Recorded)
        })();
        if !result.as_ref().is_err_and(|e: &Error| e.renderer_failure()) {
            for id in transients {
                self.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
            }
        }
        result
    }
}
