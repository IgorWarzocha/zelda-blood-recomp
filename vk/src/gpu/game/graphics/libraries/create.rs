//! Driver shader-subset creation from immutable, exactly keyed library facts.
use super::*;

impl GraphicsCompiler {
    pub(super) fn compile_shader_part(
        &self,
        key: &Key,
        cache: &PipelineCache,
    ) -> Result<Arc<Library>, Error> {
        let native = self
            .logical
            .native_graphics
            .as_ref()
            .ok_or(Error::Unsupported)?;
        let device = &self.logical.device;
        let started = std::time::Instant::now();
        let mut modules = Vec::new();
        let result = (|| {
            for stage in &key.stages {
                if !self.logical.shader_draw_parameters
                    && super::super::pipeline::uses_draw_parameters(&stage.words)
                {
                    eprintln!(
                        "vk.shader_part_failure: DrawParameters requires enabled shaderDrawParameters"
                    );
                    return Err(Error::Unsupported);
                }
                modules.push(
                    crate::gpu::shader_module::ShaderModule::new(
                        device,
                        &stage.words,
                        self.logical.maintenance5,
                    )
                    .map_err(|error| Error::PipelineCreate {
                        result: error.as_raw(),
                    })?,
                );
            }
            let mappings: Vec<Vec<_>> = key
                .stages
                .iter()
                .map(|s| {
                    s.bindings
                        .iter()
                        .map(|&(binding, kind)| {
                            descriptor_heap::Mapping::indirect(
                                binding,
                                kind,
                                s.push_offset,
                                &native.heap.properties,
                            )
                        })
                        .collect()
                })
                .collect::<Result<_, _>>()?;
            let mut mapping_infos: Vec<_> = mappings
                .iter()
                .map(|m| descriptor_heap::MappingInfo::new(m))
                .collect();
            let specialization_data: Vec<_> = key
                .stages
                .iter()
                .map(|stage| {
                    super::super::super::native::StageSpecialization::new(
                        stage.stage,
                        &key.state.specialization,
                        key.rates
                            .iter()
                            .enumerate()
                            .map(|(i, &value)| (0x5652_0000 + i as u32, value)),
                    )
                })
                .collect::<Result<_, _>>()?;
            let specializations: Vec<_> = specialization_data.iter().map(|s| s.info()).collect();
            let mut subgroups = vec![
                vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default(
                )
                .required_subgroup_size(32);
                key.stages.len()
            ];
            let stages: Vec<_> = key
                .stages
                .iter()
                .zip(modules.iter_mut())
                .zip(&specializations)
                .zip(mapping_infos.iter_mut())
                .zip(subgroups.iter_mut())
                .map(|((((s, module), specialization), mapping), subgroup)| {
                    let stage = module
                        .stage(s.stage)
                        .specialization_info(specialization)
                        .push_next(mapping);
                    if key.state.subgroup32.intersects(s.stage)
                        && crate::gpu::game::subgroup_pin::accepts_required_size(
                            s.stage,
                            &s.words,
                            self.logical.max_compute_subgroups,
                        )
                    {
                        stage.push_next(subgroup)
                    } else {
                        stage
                    }
                })
                .collect();
            let fragment = key.part == GraphicsShaderPart::Fragment;
            let dynamic_states = if fragment {
                native.fragment_states()
            } else {
                native.raster_states()
            };
            let dynamic =
                vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
            let mut clip = vk::PipelineViewportDepthClipControlCreateInfoEXT::default();
            let viewport = vk::PipelineViewportStateCreateInfo::default()
                .viewport_count(1)
                .scissor_count(1)
                .push_next(&mut clip);
            let mut provoking =
                vk::PipelineRasterizationProvokingVertexStateCreateInfoEXT::default();
            let raster = vk::PipelineRasterizationStateCreateInfo::default()
                .line_width(1.0)
                .push_next(&mut provoking);
            let mut library =
                vk::GraphicsPipelineLibraryCreateInfoEXT::default().flags(if fragment {
                    vk::GraphicsPipelineLibraryFlagsEXT::FRAGMENT_SHADER
                } else {
                    vk::GraphicsPipelineLibraryFlagsEXT::PRE_RASTERIZATION_SHADERS
                });
            let mut rendering = vk::PipelineRenderingCreateInfo::default()
                .depth_attachment_format(key.state.depth)
                .stencil_attachment_format(key.state.stencil);
            let depth = vk::PipelineDepthStencilStateCreateInfo::default();
            let multisample = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(key.state.samples)
                .sample_shading_enable(key.state.sample_shading)
                .min_sample_shading(if key.state.sample_shading { 1.0 } else { 0.0 });
            let tessellation = vk::PipelineTessellationStateCreateInfo::default()
                .patch_control_points(key.state.patch_points);
            let mut flags = vk::PipelineCreateFlags::LIBRARY_KHR;
            if let Some((id, capture)) = key
                .capture_id
                .and_then(|id| self.logical.pipeline_capture.as_ref().map(|c| (id, c)))
            {
                flags |= capture.flags(id);
                let label = format!("pipeline-{id}-{:?}", key.part);
                for stage in &key.stages {
                    capture.words(&label, stage.stage, &stage.words)?;
                }
                capture.write(&format!("{label}-state.txt"), format!("subset={:?}\nnative_abi={} subgroup32={:?} patch_points={}\nheap_push_offsets={:?}\nraster={raster:?}\nviewport={viewport:?}\ndepth={depth:?}\nmultisample={multisample:?}\ndynamic={dynamic_states:?}\nrates={:?}\nflags={flags:?}\n",key.part,key.state.native_abi,key.state.subgroup32,key.state.patch_points,key.stages.iter().map(|s|(s.stage,s.push_offset)).collect::<Vec<_>>(),key.rates).as_bytes())?;
            }
            let mut rate = vk::PipelineFragmentShadingRateStateCreateInfoKHR::default()
                .fragment_size(vk::Extent2D {
                    width: 1,
                    height: 1,
                })
                .combiner_ops([vk::FragmentShadingRateCombinerOpKHR::REPLACE; 2]);
            if self.logical.shading_rate.is_some() {
                flags |= vk::PipelineCreateFlags::RENDERING_FRAGMENT_SHADING_RATE_ATTACHMENT_KHR;
            }
            if fragment && self.logical.attachment_feedback {
                flags |= vk::PipelineCreateFlags::COLOR_ATTACHMENT_FEEDBACK_LOOP_EXT
                    | vk::PipelineCreateFlags::DEPTH_STENCIL_ATTACHMENT_FEEDBACK_LOOP_EXT;
            }
            let mut flags2 = vk::PipelineCreateFlags2CreateInfoKHR::default().flags(
                vk::PipelineCreateFlags2KHR::from_raw(
                    u64::from(flags.as_raw()) | descriptor_heap::PIPELINE_FLAG,
                ),
            );
            let flags2_bits = flags2.flags;
            let mut info = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                // GPL shader/output subsets share actual multisample state;
                // pre-raster also requires it unless fully dynamic (09039).
                .multisample_state(&multisample)
                .dynamic_state(&dynamic)
                .push_next(&mut rendering)
                .push_next(&mut library)
                .push_next(&mut flags2);
            if fragment {
                info = info.depth_stencil_state(&depth);
            } else {
                info = info.viewport_state(&viewport).rasterization_state(&raster);
                if key.state.patch_points != 0 {
                    info = info.tessellation_state(&tessellation);
                }
            }
            // Shading-rate state is shared by both shader subsets (06639),
            // including its dynamic declaration; never let FS silently use a
            // static default while pre-raster and the executable use commands.
            if self.logical.shading_rate.is_some() {
                info = info.push_next(&mut rate);
            }
            let mut created = cache.create_graphics(device, &[info]);
            if let Err((_, result)) = &created
                && crate::gpu::pipeline_cache::retry::allow(*result, info.flags, flags2_bits)
            {
                let result = *result;
                let failed = std::mem::replace(&mut created, Ok(Vec::new()));
                if let Err((pipelines, _)) = failed {
                    crate::gpu::pipeline_cache::retry::destroy(device, &pipelines);
                }
                crate::gpu::pipeline_cache::retry::mark_unoptimized(&mut info.flags, info.p_next);
                created = cache.create_graphics(device, &[info]);
                crate::gpu::pipeline_cache::retry::note(
                    "graphics-library",
                    result,
                    match &created {
                        Ok(_) => vk::Result::SUCCESS,
                        Err((_, result)) => *result,
                    },
                );
            }
            let handle = match created {
                Ok(pipelines) => pipelines[0],
                Err((pipelines, result)) => {
                    for pipeline in pipelines {
                        unsafe {
                            device.destroy_pipeline(pipeline, None);
                        }
                    }
                    eprintln!(
                        "vk.shader_part_failure: {:?} native creation result={result:?}",
                        key.part
                    );
                    return Err(Error::PipelineCreate {
                        result: result.as_raw(),
                    });
                }
            };
            if let Some((id, capture)) = key
                .capture_id
                .and_then(|id| self.logical.pipeline_capture.as_ref().map(|c| (id, c)))
            {
                if let Err(error) =
                    capture.native(device, &format!("pipeline-{id}-{:?}", key.part), handle)
                {
                    unsafe {
                        device.destroy_pipeline(handle, None);
                    }
                    return Err(error);
                }
            }
            Ok(Arc::new(Library { handle }))
        })();
        eprintln!(
            "vk.shader_part native-{:?} native_abi={} subgroup32={:?} samples={:?} stages={} words={} elapsed_ms={} success={}; native shader subset only, not an executable PSO or frame",
            key.part,
            key.state.native_abi,
            key.state.subgroup32,
            key.state.samples,
            key.stages.len(),
            key.stages.iter().map(|s| s.words.len()).sum::<usize>(),
            started.elapsed().as_millis(),
            result.is_ok()
        );
        result
    }
}
