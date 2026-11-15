//! Vulkan object creation and cleanup after interface/layout validation.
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
                .filter(|((((s, _), _), _), _)| {
                    if s.stage == vk::ShaderStageFlags::FRAGMENT {
                        fragment.is_none()
                    } else {
                        pre_raster.is_none()
                    }
                })
                .map(|((((s, module), specialization), mapping), subgroup)| {
                    let mut stage = module
                        .as_mut()
                        .expect("unlinked shader stage")
                        .stage(s.stage)
                        .specialization_info(specialization);
                    if native.is_some_and(|n| n.subgroup32.intersects(s.stage)) {
                        stage = stage.push_next(subgroup);
                    }
                    if heap_stages.is_some() {
                        stage.push_next(mapping)
                    } else {
                        stage
                    }
                })
                .collect();
            let vertex = vk::PipelineVertexInputStateCreateInfo::default()
                .vertex_binding_descriptions(spec.vertex_bindings)
                .vertex_attribute_descriptions(spec.vertex_attributes);
            let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
                .topology(spec.topology)
                .primitive_restart_enable(spec.primitive_restart);
            let tessellation = vk::PipelineTessellationStateCreateInfo::default()
                .patch_control_points(native.map_or(0, |n| n.patch_control_points));
            let mut clip = vk::PipelineViewportDepthClipControlCreateInfoEXT::default()
                .negative_one_to_one(spec.negative_one_to_one);
            let mut viewport = vk::PipelineViewportStateCreateInfo::default()
                .viewport_count(1)
                .scissor_count(1);
            if self.logical.depth_clip_control {
                viewport = viewport.push_next(&mut clip);
            }
            let r = &spec.raster;
            let bias = r.depth_bias.unwrap_or_default();
            let mut provoking =
                vk::PipelineRasterizationProvokingVertexStateCreateInfoEXT::default()
                    .provoking_vertex_mode(vk::ProvokingVertexModeEXT::LAST_VERTEX);
            let mut raster = vk::PipelineRasterizationStateCreateInfo::default()
                .depth_clamp_enable(r.depth_clamp)
                .rasterizer_discard_enable(r.discard)
                .polygon_mode(r.polygon)
                .cull_mode(r.cull)
                .front_face(r.front)
                .line_width(r.line_width)
                .depth_bias_enable(r.depth_bias.is_some())
                .depth_bias_constant_factor(bias[0])
                .depth_bias_clamp(bias[1])
                .depth_bias_slope_factor(bias[2]);
            if r.provoking_vertex_last {
                raster = raster.push_next(&mut provoking);
            }
            let sample_mask = [spec.sample_mask; 2];
            let multisample = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(samples)
                .sample_shading_enable(sample_shading)
                .min_sample_shading(if sample_shading { 1.0 } else { 0.0 })
                .sample_mask(&sample_mask[..samples.as_raw().div_ceil(32) as usize])
                .alpha_to_coverage_enable(spec.alpha_to_coverage);
            let d = &spec.depth;
            let depth = vk::PipelineDepthStencilStateCreateInfo::default()
                .depth_test_enable(d.test)
                .depth_write_enable(d.write)
                .depth_compare_op(d.compare)
                .stencil_test_enable(d.stencil)
                .front(d.front)
                .back(d.back);
            let dynamic_output = dynamic_native
                && self
                    .logical
                    .native_graphics
                    .as_ref()
                    .is_some_and(|n| n.output_supported());
            let attachments: Vec<_> = spec
                .colors
                .iter()
                .map(|c| {
                    if dynamic_output {
                        vk::PipelineColorBlendAttachmentState::default()
                    } else {
                        c.blend
                    }
                })
                .collect();
            let logic_op = (!dynamic_output).then_some(spec.logic_op).flatten();
            let blend = vk::PipelineColorBlendStateCreateInfo::default()
                .attachments(&attachments)
                .blend_constants(spec.blend_constants)
                .logic_op_enable(logic_op.is_some())
                .logic_op(logic_op.unwrap_or(vk::LogicOp::COPY));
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
                vec![vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]
            };
            let dynamic =
                vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
            let colors: Vec<_> = spec.colors.iter().map(|c| c.format).collect();
            let mut rendering = vk::PipelineRenderingCreateInfo::default()
                .color_attachment_formats(&colors)
                .depth_attachment_format(spec.depth_format)
                .stencil_attachment_format(spec.stencil_format);
            let mut info = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&multisample)
                .depth_stencil_state(&depth)
                .color_blend_state(&blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut rendering);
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
            if !mesh {
                info = info
                    .vertex_input_state(&vertex)
                    .input_assembly_state(&assembly);
                if native.is_some_and(|n| n.patch_control_points != 0) {
                    info = info.tessellation_state(&tessellation);
                }
            }
            if let Some((id, capture)) = capture {
                info.flags |= capture.flags(id);
                let label = format!("pipeline-{id}");
                capture.write(&format!("{label}-state.txt"), format!("linked_pre={} linked_fs={}\nvertex_bindings={:?}\nvertex_attributes={:?}\ntopology={:?} restart={}\nraster={:?}\nnegative_one_to_one={}\ndepth={:?}\nsample_mask={:#x} alpha_to_coverage={} samples={samples:?}\ncolors={:?}\nblend={:?}\nblend_constants={:?} logic_op={:?}\nformats=({:?},{:?})\nshading_rate={:?}\ndynamic={:?}\ndescriptors={:?}\n", pre_raster.is_some(),fragment.is_some(),spec.vertex_bindings,spec.vertex_attributes,spec.topology,spec.primitive_restart,spec.raster,spec.negative_one_to_one,spec.depth,spec.sample_mask,spec.alpha_to_coverage,colors,attachments,spec.blend_constants,spec.logic_op,spec.depth_format,spec.stencil_format,shading_rate,dynamic_states,spec.bindings).as_bytes())?;
                for (index, stage) in spec.stages.iter().enumerate() {
                    let words = heap_stages
                        .as_ref()
                        .map_or(stage.spirv, |s| s[index].words.as_ref());
                    capture.words(&label, stage.stage, words)?;
                }
            }
            if native.is_some_and(|options| options.cache_only) {
                info.flags |= vk::PipelineCreateFlags::FAIL_ON_PIPELINE_COMPILE_REQUIRED;
            }
            let mut flags2 = vk::PipelineCreateFlags2CreateInfoKHR::default().flags(
                vk::PipelineCreateFlags2KHR::from_raw(
                    u64::from(info.flags.as_raw()) | crate::gpu::descriptor_heap::PIPELINE_FLAG,
                ),
            );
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
            match cache.create_graphics(device, &[info]) {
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
