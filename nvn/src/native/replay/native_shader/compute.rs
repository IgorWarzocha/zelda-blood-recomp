use super::*;
use crate::native::DeviceSession;
use crate::native::replay::compute::ComputeStep;
mod output;

pub(in crate::native::replay) fn key(
    artifact: &n::Artifact,
    declarations: &[g::DescriptorBinding],
    caps: vk::NativeCapabilities,
) -> pipeline::Key {
    pipeline::compute_key(artifact, Arc::from(declarations), caps)
}

impl Executor {
    pub(super) fn prepare_native_shader(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        source: &n::Source,
        input: StageProduct,
        dispatch_groups: Option<[u32; 3]>,
        transients: &mut Vec<u64>,
    ) -> Result<Prepared, Error> {
        let companion = self.scene_compute_stage(source)?.is_some();
        let readonly = ReadOnlyInputs::new(self, runtime, std::slice::from_ref(&input), &[], None)?;
        let mut admission = std::mem::take(&mut self.native_input_admission);
        let result = self.prepare_native_shader_admitted(
            runtime,
            serial,
            source,
            input,
            dispatch_groups,
            dispatch_groups.is_none(),
            companion,
            transients,
            &mut admission,
            readonly.as_ref(),
        );
        self.native_input_admission = admission;
        result
    }

    pub(in crate::native::replay) fn native_compute(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        source: &n::Source,
        groups: [u32; 3],
        indirect: Option<g::IndirectBuffer>,
        indirect_guest: Option<u64>,
    ) -> Result<ComputeStep, Error> {
        let mut transients = Vec::new();
        self.begin_immutable_input_operation()?;
        let result = (|| {
            let product =
                self.native_shader_product(runtime, source, n::Specialization::default())?;
            self.native_compute_pipeline(runtime, &product.product)?;
            let mut shader = self.prepare_native_shader(
                runtime,
                serial,
                source,
                product,
                indirect.is_none().then_some(groups),
                &mut transients,
            )?;
            if shader.artifact.stage != n::Stage::Compute {
                return Err(Error::Argument);
            }
            shader
                .fault
                .native_launch(self, runtime, groups, indirect, indirect_guest)?;
            let base = shader.compute_key.as_ref().ok_or(Error::Argument)?;
            self.programs.pipelines.poll_variants(&mut self.gpu)?;
            let mut options = pipeline::compute_options(self.gpu.native_capabilities());
            options.specialization = self
                .programs
                .pipelines
                .specialize(base, Arc::from([shader.state_specialization.clone()]))?;
            let key = base
                .clone()
                .with_specialization(options.specialization.clone());
            let id = if let Some(&id) = self.programs.pipelines.get(&key) {
                id
            } else {
                let generic = if let Some(&id) = self.programs.pipelines.get(base) {
                    id
                } else {
                    // Resource preparation may refresh a typed product after an
                    // ordered input copy. Its new exact key needs its own PSO.
                    self.native_compute_pipeline(runtime, &shader.product)?
                };
                if let Some(permit) = self
                    .programs
                    .pipelines
                    .reserve_variant(&mut self.gpu, &key)?
                {
                    let id = self.id()?;
                    self.programs.pipelines.submit_variant(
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
            if let Some((buffer, offset, _)) = shader.driver
                && let Some(args) = indirect
            {
                self.gpu
                    .copy_buffer(args.buffer, args.offset, buffer, offset + 4, 12)
                    .map_err(Error::Renderer)?;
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
            self.refresh_gpu_texture_sources(runtime)?;
            let scene_companion = self.prepare_scene_compute(
                runtime,
                source,
                &shader,
                groups,
                indirect,
                &mut transients,
            )?;
            // Companion roots can have a different private span-map shape.
            // Execute the original generic product, never its old root variant.
            let scene_pipeline = if scene_companion.is_some() {
                Some(
                    self.programs
                        .pipelines
                        .get(base)
                        .copied()
                        .ok_or(Error::Argument)?,
                )
            } else {
                None
            };
            self.begin_visual_compute_capture(runtime, &shader, id, groups, indirect)?;
            let identity = shader.identity;
            self.snapshot_storage_fault_inputs(
                runtime,
                identity,
                &shader.uses,
                &mut shader.fault,
                &mut transients,
                id,
                serial,
                groups,
                indirect,
            )?;
            let audit = self.audit.begin(id, || format!("op=native-compute source={identity:02x?} program={serial} groups={groups:?} indirect={indirect:?}"));
            self.audit.bindings(&[], &shader.images);
            self.audit_images(runtime, &shader.images);
            self.audit.pair_compute(audit.is_some());
            self.audit_compute_image_inputs(runtime, serial, &shader.images)?;
            self.audit_world_consumer(
                runtime,
                shader.images.iter(),
                shader
                    .images
                    .iter()
                    .filter(|binding| binding.storage_write == Some(true))
                    .filter_map(|binding| binding.view),
                || format!("native-compute pipeline={id} source={identity:02x?}"),
            )?;
            let scene_graph = self.snapshot_scene_operation(
                runtime,
                super::super::scene::Launch::Compute { groups, indirect },
                std::slice::from_ref(&shader),
                &shader.images,
                &[],
            );
            let output = self.prepare_compute_output(runtime, &shader, id, groups, indirect)?;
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
            let output = if let Some(output) = output {
                self.guest_operation_recorded = true;
                Some(self.record_compute_output(output)?)
            } else {
                None
            };
            crate::native::lifecycle::catalog(|| self.programs.pipelines.observed_ids());
            crate::native::lifecycle::used("compute", id, || {
                format!(
                    "serial={serial} key={:?} source={:02x?} artifact={:02x?}",
                    self.programs.pipelines.observed_key(id),
                    shader.identity,
                    shader.artifact.fingerprint
                )
            });
            if scene_companion.is_some() {
                self.guest_operation_recorded = true;
            }
            if let Some(companion) = scene_companion {
                self.record_scene_compute(
                    runtime,
                    companion,
                    scene_pipeline.ok_or(Error::Argument)?,
                )?;
            }
            self.complete_visual_capture_operation(id, &shader.image_writes)?;
            self.producer_native_sources = vec![(n::Stage::Compute, shader.identity)];
            self.capture_native_pipeline(
                runtime,
                id,
                std::slice::from_ref(&shader),
                &shader.images,
                &shader.image_writes,
            );
            self.trace_scene_operation(scene_graph);
            self.record_buffer_writes(runtime, &shader.written)?;
            self.record_storage_fault_checks(runtime, &[shader.fault])?;
            self.audit.phase(audit, "native-compute-record", true);
            self.audit.finish_compute();
            for attached in shader.image_writes {
                self.texture_written(runtime, attached)?;
            }
            if let Some(output) = output {
                self.finish_compute_output(runtime, output)?;
            }
            if !self.reported_dispatch {
                self.reported_dispatch = true;
                eprintln!(
                    "nvn: first original Ampere compute dispatch recorded; physical fault verdict gates canonical publication"
                );
            }
            Ok(ComputeStep::Recorded)
        })();
        self.finish_immutable_input_operation(&mut transients)?;
        if !result.as_ref().is_err_and(|e: &Error| e.renderer_failure()) {
            for id in transients {
                self.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
            }
        }
        result
    }

    fn native_compute_pipeline(
        &mut self,
        runtime: &DeviceSession,
        product: &Arc<metadata::Product>,
    ) -> Result<u64, Error> {
        let base = product.compute_key.as_ref().ok_or(Error::Argument)?;
        self.programs
            .pipelines
            .poll_required(&mut self.gpu, &mut self.native_pipeline_counts)?;
        if let Some(&id) = self.programs.pipelines.get(base) {
            return Ok(id);
        }
        let permit = self
            .programs
            .pipelines
            .reserve_required(&mut self.gpu, base)?;
        self.reclaim_compute_headroom(runtime, product.artifact.spirv.len())?;
        let id = self.id()?;
        eprintln!(
            "nvn: REQUIRED exact generic compute pipeline prepare id={id} prepared_exact_key=false source={:02x?} words={} local={:?}; immutable product preflight before live resource preparation",
            product.identity,
            product.artifact.spirv.len(),
            product.artifact.local_size
        );
        let options = pipeline::compute_options(self.gpu.native_capabilities());
        let signal = self.programs.pipelines.submit_required_compute(
            permit,
            base.clone(),
            id,
            product.clone(),
            options,
        )?;
        Err(Error::NativeCompilationPending(signal))
    }
}
