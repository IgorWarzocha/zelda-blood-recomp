//! Vulkan object creation and cleanup after interface/layout validation.
use super::super::fixed::{DYNAMIC_RECTANGLES, FixedStorage, GraphicsRecipe};
use super::*;

impl GraphicsCompiler {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_handle(
        &self,
        spec: &GraphicsPipeline<'_>,
        cache: &crate::gpu::pipeline_cache::PipelineCache,
        heap_stages: Option<&[super::super::heap::Stage]>,
        pre_raster: Option<&std::sync::Arc<super::super::libraries::Library>>,
        fragment: Option<&std::sync::Arc<super::super::libraries::Library>>,
        layout: vk::PipelineLayout,
        native: Option<&super::super::super::native::NativePipelineOptions>,
        samples: vk::SampleCountFlags,
        sample_shading: bool,
        shading_rate: super::super::ShadingRateState,
        capture: Option<(u64, &crate::gpu::pipeline_capture::Capture)>,
        mesh: bool,
        dynamic_native: bool,
    ) -> Result<vk::Pipeline, Error> {
        let device = &self.logical.device;
        let mut modules = Vec::new();
        let result = (|| {
            for (index, stage) in spec.stages.iter().enumerate() {
                if if stage.stage == vk::ShaderStageFlags::FRAGMENT {
                    fragment.is_some()
                } else {
                    pre_raster.is_some()
                } {
                    modules.push(None);
                    continue;
                }
                let code = heap_stages
                    .as_ref()
                    .map_or(stage.spirv, |stages| stages[index].words.as_ref());
                let module = crate::gpu::shader_module::ShaderModule::new(
                    device,
                    code,
                    self.logical.maintenance5,
                )
                .map_err(|error| {
                    validate::pipeline_failure(spec, "create_shader_module", &[]);
                    eprintln!(
                        "vk.pipeline_failure result={error:?} failed_stage={:?}",
                        stage.stage
                    );
                    Error::PipelineCreate {
                        result: error.as_raw(),
                    }
                })?;
                modules.push(Some(module));
            }
            let specialization_data: Vec<_> = spec
                .stages
                .iter()
                .map(|stage| {
                    super::super::super::native::StageSpecialization::new(
                        stage.stage,
                        native.map_or(&[][..], |options| &options.specialization),
                        shading_rate
                            .primitive_rates
                            .iter()
                            .enumerate()
                            .map(|(i, &value)| (0x5652_0000 + i as u32, value)),
                    )
                })
                .collect::<Result<_, _>>()?;
            let specializations: Vec<_> = specialization_data.iter().map(|s| s.info()).collect();
            let heap_mappings: Vec<_> = if let Some(stages) = &heap_stages {
                let native = self.logical.native_graphics.as_ref().ok_or(Error::Phase)?;
                stages
                    .iter()
                    .map(|s| s.mappings(&native.heap.properties))
                    .collect::<Result<_, _>>()?
            } else {
                vec![Vec::new(); spec.stages.len()]
            };
            let mut heap_infos: Vec<_> = heap_mappings
                .iter()
                .map(|m| crate::gpu::descriptor_heap::MappingInfo::new(m))
                .collect();
            let mut subgroup_infos = vec![
                    vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default()
                        .required_subgroup_size(32);
                    spec.stages.len()
                ];
            let stages: Vec<_> = spec
                .stages
                .iter()
                .zip(modules.iter_mut())
                .zip(&specializations)
                .zip(heap_infos.iter_mut())
                .zip(subgroup_infos.iter_mut())
                .enumerate()
                .filter(|(_, ((((s, _), _), _), _))| {
                    if s.stage == vk::ShaderStageFlags::FRAGMENT {
                        fragment.is_none()
                    } else {
                        pre_raster.is_none()
                    }
                })
                .map(
                    |(index, ((((s, module), specialization), mapping), subgroup))| {
                        let mut stage = module
                            .as_mut()
                            .expect("unlinked shader stage")
                            .stage(s.stage)
                            .specialization_info(specialization);
                        let code = heap_stages
                            .as_ref()
                            .map_or(s.spirv, |stages| stages[index].words.as_ref());
                        if native.is_some_and(|n| n.subgroup32.intersects(s.stage))
                            && crate::gpu::game::subgroup_pin::accepts_required_size(
                                s.stage,
                                code,
                                self.logical.max_compute_subgroups,
                            )
                        {
                            stage = stage.push_next(subgroup);
                        }
                        if heap_stages.is_some() {
                            stage.push_next(mapping)
                        } else {
                            stage
                        }
                    },
                )
                .collect();
            let dynamic_output = dynamic_native
                && self
                    .logical
                    .native_graphics
                    .as_ref()
                    .is_some_and(|n| n.output_supported());
            let dynamic_states = if pre_raster.is_some() || dynamic_native {
                let native = self.logical.native_graphics.as_ref().ok_or(Error::Phase)?;
                let mut states = native.raster_states();
                // The output subset shares multisample state with the fragment
                // subset; both declare the varying coverage controls dynamic.
                if fragment.is_some() || dynamic_native {
                    for state in native.fragment_states() {
                        if !states.contains(&state) {
                            states.push(state);
                        }
                    }
                }
                if dynamic_native {
                    states.push(vk::DynamicState::BLEND_CONSTANTS);
                    states.extend_from_slice(native.output_states());
                }
                states
            } else {
                DYNAMIC_RECTANGLES.to_vec()
            };
            let recipe = GraphicsRecipe::from(spec);
            let mut fixed = FixedStorage::new(&recipe, dynamic_output);
            if let Some((id, capture)) = capture {
                let label = format!("pipeline-{id}");
                capture.write(&format!("{label}-state.txt"), format!("linked_pre={} linked_fs={}\nvertex_bindings={:?}\nvertex_attributes={:?}\ntopology={:?} restart={}\nraster={:?}\nnegative_one_to_one={}\ndepth={:?}\nsample_mask={:#x} alpha_to_coverage={} samples={samples:?}\ncolors={:?}\nblend={:?}\nblend_constants={:?} logic_op={:?}\nformats=({:?},{:?})\nshading_rate={:?}\ndynamic={:?}\ndescriptors={:?}\n", pre_raster.is_some(),fragment.is_some(),spec.vertex_bindings,spec.vertex_attributes,spec.topology,spec.primitive_restart,spec.raster,spec.negative_one_to_one,spec.depth,spec.sample_mask,spec.alpha_to_coverage,fixed.colors,fixed.attachments,spec.blend_constants,spec.logic_op,spec.depth_format,spec.stencil_format,shading_rate,dynamic_states,spec.bindings).as_bytes())?;
                for (index, stage) in spec.stages.iter().enumerate() {
                    let words = heap_stages
                        .as_ref()
                        .map_or(stage.spirv, |s| s[index].words.as_ref());
                    capture.words(&label, stage.stage, words)?;
                }
            }
            let mut fixed = fixed.state(
                &recipe,
                samples,
                sample_shading,
                native.map_or(0, |n| n.patch_control_points),
                self.logical.depth_clip_control,
                &dynamic_states,
            );
            let mut info = fixed.info(&stages, layout, mesh);
            let mut native_shading_rate =
                vk::PipelineFragmentShadingRateStateCreateInfoKHR::default()
                    .fragment_size(vk::Extent2D {
                        width: 1,
                        height: 1,
                    })
                    .combiner_ops([
                        vk::FragmentShadingRateCombinerOpKHR::REPLACE,
                        spec.shading_rate.combiner,
                    ]);
            if self.logical.shading_rate.is_some() {
                info = info
                    .push_next(&mut native_shading_rate)
                    .flags(vk::PipelineCreateFlags::RENDERING_FRAGMENT_SHADING_RATE_ATTACHMENT_KHR);
            }
            // Static feedback flags avoid requiring the independent EXT
            // dynamic-state extension. Layout selects the affected attachments.
            if self.logical.attachment_feedback {
                info.flags |= vk::PipelineCreateFlags::COLOR_ATTACHMENT_FEEDBACK_LOOP_EXT
                    | vk::PipelineCreateFlags::DEPTH_STENCIL_ATTACHMENT_FEEDBACK_LOOP_EXT;
            }
            if let Some((id, capture)) = capture {
                info.flags |= capture.flags(id);
            }
            if native.is_some_and(|options| options.cache_only) {
                info.flags |= vk::PipelineCreateFlags::FAIL_ON_PIPELINE_COMPILE_REQUIRED;
            }
            let mut flags2 = vk::PipelineCreateFlags2CreateInfoKHR::default().flags(
                vk::PipelineCreateFlags2KHR::from_raw(
                    u64::from(info.flags.as_raw()) | crate::gpu::descriptor_heap::PIPELINE_FLAG,
                ),
            );
            let flags2_bits = flags2.flags;
            if heap_stages.is_some() {
                info = info.push_next(&mut flags2);
            }
            let libraries: Vec<_> = pre_raster
                .iter()
                .chain(fragment.iter())
                .map(|library| library.handle)
                .collect();
            let mut links = vk::PipelineLibraryCreateInfoKHR::default().libraries(&libraries);
            let mut subsets = vk::GraphicsPipelineLibraryCreateInfoEXT::default().flags(
                (if fragment.is_none() {
                    vk::GraphicsPipelineLibraryFlagsEXT::FRAGMENT_SHADER
                } else {
                    vk::GraphicsPipelineLibraryFlagsEXT::empty()
                }) | vk::GraphicsPipelineLibraryFlagsEXT::FRAGMENT_OUTPUT_INTERFACE
                    | if mesh {
                        vk::GraphicsPipelineLibraryFlagsEXT::empty()
                    } else {
                        vk::GraphicsPipelineLibraryFlagsEXT::VERTEX_INPUT_INTERFACE
                    },
            );
            if pre_raster.is_some() {
                info = info.push_next(&mut links).push_next(&mut subsets);
            }
            let mut created = cache.create_graphics(device, &[info]);
            if heap_stages.is_some()
                && let Err((_, error)) = &created
                && crate::gpu::pipeline_cache::retry::allow(*error, info.flags, flags2_bits)
            {
                let error = *error;
                let failed = std::mem::replace(&mut created, Ok(Vec::new()));
                if let Err((pipelines, _)) = failed {
                    crate::gpu::pipeline_cache::retry::destroy(device, &pipelines);
                }
                crate::gpu::pipeline_cache::retry::mark_unoptimized(&mut info.flags, info.p_next);
                created = cache.create_graphics(device, &[info]);
                crate::gpu::pipeline_cache::retry::note(
                    "graphics",
                    error,
                    match &created {
                        Ok(_) => vk::Result::SUCCESS,
                        Err((_, result)) => *result,
                    },
                );
            }
            match created {
                Ok(pipelines) => Ok(pipelines[0]),
                Err((pipelines, error)) => {
                    if error != vk::Result::PIPELINE_COMPILE_REQUIRED {
                        validate::pipeline_failure(spec, "create_graphics_pipelines", &[]);
                        eprintln!("vk.pipeline_failure result={error:?}");
                    }
                    for pipeline in pipelines {
                        unsafe { device.destroy_pipeline(pipeline, None) };
                    }
                    Err(if error == vk::Result::PIPELINE_COMPILE_REQUIRED {
                        Error::PipelineCompileRequired
                    } else {
                        Error::PipelineCreate {
                            result: error.as_raw(),
                        }
                    })
                }
            }
        })();
        result
    }
}
