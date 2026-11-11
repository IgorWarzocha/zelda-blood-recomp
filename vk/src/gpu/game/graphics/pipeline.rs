mod validate;
use super::{super::GameRenderer, DescriptorBinding, GraphicsPipeline};
use crate::Error;
use ash::vk;

pub(super) struct Pipeline {
    pub handle: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    pub set_layout: vk::DescriptorSetLayout,
    pub bindings: Vec<DescriptorBinding>,
    pub colors: Vec<vk::Format>,
    pub depth: vk::Format,
    pub stencil: vk::Format,
    pub vertex_bindings: Vec<vk::VertexInputBindingDescription>,
    pub attributes: Vec<vk::VertexInputAttributeDescription>,
    pub restart: bool,
    pub mesh: bool,
    pub task: bool,
    pub writes_sample_mask: bool,
    pub shading_rate: super::ShadingRateState,
    pub guest_primitive_rates: [u32; 16],
    pub heap: Option<super::heap::Plan>,
    pub pre_raster: Option<std::sync::Arc<super::libraries::Library>>,
    pub fragment: Option<std::sync::Arc<super::libraries::Library>>,
    pub depth_state: super::DepthState,
    pub sample_mask: u32,
    pub alpha_to_coverage: bool,
    pub raster: super::RasterState,
    pub negative_one_to_one: bool,
    pub native: Option<super::super::native::NativePipelineOptions>,
    pub stages: vk::ShaderStageFlags,
    pub samples: vk::SampleCountFlags,
}
impl Pipeline {
    pub(super) fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_pipeline(self.handle, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}
pub(super) fn supported_descriptor(kind: vk::DescriptorType) -> bool {
    matches!(
        kind,
        vk::DescriptorType::UNIFORM_BUFFER
            | vk::DescriptorType::STORAGE_BUFFER
            | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
            | vk::DescriptorType::SAMPLED_IMAGE
            | vk::DescriptorType::STORAGE_IMAGE
            | vk::DescriptorType::SAMPLER
            | vk::DescriptorType::UNIFORM_TEXEL_BUFFER
            | vk::DescriptorType::STORAGE_TEXEL_BUFFER
    )
}
impl GameRenderer {
    pub(in crate::gpu::game) fn install_graphics_native_inner(
        &mut self,
        id: u64,
        spec: &GraphicsPipeline<'_>,
        options: super::super::native::NativePipelineOptions,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.pipelines.contains_key(&id) {
            return Err(Error::Phase);
        }
        let pipeline = self.compiler().build_graphics_native(
            spec,
            &self.logical.pipeline_cache,
            Some(id),
            options,
        )?;
        self.graphics.pipelines.insert(id, pipeline);
        Ok(())
    }

    pub fn install_graphics(&mut self, id: u64, spec: &GraphicsPipeline<'_>) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.pipelines.contains_key(&id) {
            return Err(Error::Phase);
        }
        let pipeline = self
            .compiler()
            .build_graphics(spec, &self.logical.pipeline_cache, Some(id))
            .map_err(|error| {
                eprintln!("vk.pipeline_failure install_id={id} error={error:?}");
                error
            })?;
        self.graphics.pipelines.insert(id, pipeline);
        Ok(())
    }

    pub(super) fn compiler(&self) -> GraphicsCompiler {
        GraphicsCompiler {
            loaded: self.loaded.clone(),
            logical: self.logical.clone(),
            physical: self.adapter.physical,
            lifetime: self.lifetime.clone(),
        }
    }

    pub(super) fn build_graphics(&self, spec: &GraphicsPipeline<'_>) -> Result<Pipeline, Error> {
        self.compiler()
            .build_graphics(spec, &self.logical.pipeline_cache, None)
    }
    pub fn destroy_graphics(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let pipeline = self.graphics.pipelines.remove(&id).ok_or(Error::Missing)?;
        self.defer_release(move |device| pipeline.destroy(device));
        Ok(())
    }
}

/// Immutable device/compiler ownership, with no queue or renderer maps shared
/// across compiler threads. All installed objects remain owned by GameRenderer.
pub(super) struct GraphicsCompiler {
    loaded: std::sync::Arc<crate::gpu::instance::Loaded>,
    pub(super) logical: std::sync::Arc<crate::gpu::logical::Logical>,
    physical: vk::PhysicalDevice,
    lifetime: std::sync::Arc<super::super::submission::DeviceLifetime>,
}

impl GraphicsCompiler {
    fn is_faulted(&self) -> bool {
        self.lifetime
            .faulted
            .load(std::sync::atomic::Ordering::Acquire)
    }
    pub(super) fn build_graphics(
        &self,
        spec: &GraphicsPipeline<'_>,
        cache: &crate::gpu::pipeline_cache::PipelineCache,
        id: Option<u64>,
    ) -> Result<Pipeline, Error> {
        self.build_graphics_options(spec, cache, id, None)
    }

    pub(super) fn build_graphics_native(
        &self,
        spec: &GraphicsPipeline<'_>,
        cache: &crate::gpu::pipeline_cache::PipelineCache,
        id: Option<u64>,
        native: super::super::native::NativePipelineOptions,
    ) -> Result<Pipeline, Error> {
        self.build_graphics_options(spec, cache, id, Some(native))
    }

    fn build_graphics_options(
        &self,
        spec: &GraphicsPipeline<'_>,
        cache: &crate::gpu::pipeline_cache::PipelineCache,
        id: Option<u64>,
        native: Option<super::super::native::NativePipelineOptions>,
    ) -> Result<Pipeline, Error> {
        let capture = id.and_then(|id| {
            self.logical
                .pipeline_capture
                .as_ref()
                .filter(|c| c.selected(id))
                .map(|c| (id, c))
        });
        let stages_mask = spec
            .stages
            .iter()
            .fold(vk::ShaderStageFlags::empty(), |mask, s| mask | s.stage);
        let samples =
            super::super::native::sample_count(native.map_or(1, |n| n.rasterization_samples))?;
        let sample_shading = samples != vk::SampleCountFlags::TYPE_1
            && spec.stages.iter().any(|s| {
                s.stage == vk::ShaderStageFlags::FRAGMENT && requires_sample_shading(s.spirv)
            });
        if sample_shading && self.logical.core_features.sample_rate_shading == 0 {
            return Err(Error::Unsupported);
        }
        if let Some(options) = native {
            for stage in spec.stages {
                super::super::native::validate_entry(stage.spirv, stage.stage)?;
                super::super::native::validate_hardware(
                    stage.spirv,
                    stage.stage,
                    options,
                    self.logical.cooperative_matrix,
                )?;
            }
            if !self.logical.buffer_device_address
                || self.logical.limits.max_push_constants_size
                    < super::super::native::NATIVE_ROOT_BYTES
                || !self.logical.native_shader_stages.contains(stages_mask)
                || !stages_mask.contains(options.subgroup32)
                || !self
                    .logical
                    .native_subgroup32_stages
                    .contains(options.subgroup32)
            {
                eprintln!(
                    "vk.native_pipeline: unsupported native stage/root/wave32 contract stages={stages_mask:?} requested32={:?} native32={:?}",
                    options.subgroup32, self.logical.native_subgroup32_stages
                );
                return Err(Error::Unsupported);
            }
        }
        let (mesh, task, bindings) = self.validate_graphics(spec, native)?;
        if !matches!(
            spec.shading_rate.combiner,
            vk::FragmentShadingRateCombinerOpKHR::KEEP
                | vk::FragmentShadingRateCombinerOpKHR::REPLACE
                | vk::FragmentShadingRateCombinerOpKHR::MIN
                | vk::FragmentShadingRateCombinerOpKHR::MAX
        ) {
            eprintln!("vk.pipeline_failure: unsupported palette shading-rate combiner");
            return Err(Error::Unsupported);
        }
        let native_rates = spec.stages.iter().any(|s| {
            let mut offset = 5;
            while let Some(&word) = s.spirv.get(offset) {
                let count = (word >> 16) as usize;
                if count == 0 || offset + count > s.spirv.len() {
                    break;
                }
                // Only the primitive output requires the primitive feature;
                // a fragment ShadingRateKHR input uses the same capability.
                let primitive = match word & 0xffff {
                    71 if count == 4 => s.spirv[offset + 2] == 11 && s.spirv[offset + 3] == 4432,
                    72 if count == 5 => s.spirv[offset + 3] == 11 && s.spirv[offset + 4] == 4432,
                    _ => false,
                };
                if primitive {
                    return true;
                }
                offset += count;
            }
            false
        });
        if native_rates
            && !self
                .logical
                .shading_rate
                .as_ref()
                .is_some_and(|c| c.primitive)
        {
            eprintln!("vk.pipeline_failure: shader requires native primitiveFragmentShadingRate");
            return Err(Error::Unsupported);
        }
        if native_rates && mesh && !self.logical.primitive_rate_mesh {
            eprintln!(
                "vk.pipeline_failure: mesh shader requires native primitiveFragmentShadingRateMeshShader"
            );
            return Err(Error::Unsupported);
        }
        if !matches!(
            spec.shading_rate.combiner,
            vk::FragmentShadingRateCombinerOpKHR::KEEP
                | vk::FragmentShadingRateCombinerOpKHR::REPLACE
        ) && !self
            .logical
            .shading_rate
            .as_ref()
            .is_some_and(|c| c.nontrivial_combiners)
        {
            eprintln!(
                "vk.pipeline_failure: palette factorization requires nontrivial shading-rate combiners"
            );
            return Err(Error::Unsupported);
        }
        let writes_sample_mask = spec
            .stages
            .iter()
            .any(|s| s.stage == vk::ShaderStageFlags::FRAGMENT && writes_sample_mask(s.spirv));
        let mut shading_rate = spec.shading_rate;
        if let Some(caps) = &self.logical.shading_rate {
            for encoded in &mut shading_rate.primitive_rates {
                *encoded = caps.refine_for(
                    *encoded,
                    writes_sample_mask && !caps.shader_sample_mask,
                    samples,
                )?;
            }
        }
        let heap_stages = if (spec.native_shader_parts || native.is_some())
            && (native.is_none() || !bindings.is_empty())
            && self.logical.native_graphics.as_ref().is_some_and(|device| {
                !device.diagnostic_sets
                    && (native.is_none()
                        || device.heap.properties.max_push_data
                            >= super::super::native::NATIVE_HEAP_END)
            }) {
            Some(if native.is_some() {
                spec.stages
                    .iter()
                    .map(|s| {
                        super::heap::native_stage(
                            s.stage,
                            s.spirv,
                            bindings
                                .iter()
                                .filter(|b| b.stages.intersects(s.stage))
                                .map(|b| (b.binding, b.kind)),
                        )
                    })
                    .collect::<Result<Vec<_>, Error>>()?
            } else {
                super::heap::stages(spec)?
            })
        } else {
            None
        };
        let heap_plan = heap_stages
            .as_ref()
            .map(|stages| super::heap::Plan::new(stages))
            .transpose()?;
        let pre_raster = heap_stages
            .as_ref()
            .filter(|_| {
                native.is_none() && {
                    self.logical
                        .native_graphics
                        .as_ref()
                        .is_some_and(|n| n.diagnostic_gpl)
                }
            })
            .map(|stages| {
                self.pre_raster_library(
                    stages,
                    shading_rate.primitive_rates,
                    cache,
                    capture.map(|(id, _)| id),
                )
            })
            .transpose()?;
        let fragment = heap_stages
            .as_ref()
            .filter(|_| {
                native.is_none() && {
                    self.logical
                        .native_graphics
                        .as_ref()
                        .is_some_and(|n| n.diagnostic_gpl)
                }
            })
            .filter(|stages| {
                stages
                    .iter()
                    .any(|s| s.stage == vk::ShaderStageFlags::FRAGMENT)
            })
            .map(|stages| {
                self.shader_library(
                    super::GraphicsShaderPart::Fragment,
                    stages,
                    [0; 16],
                    cache,
                    capture.map(|(id, _)| id),
                )
            })
            .transpose()?;
        let device = &self.logical.device;
        let vk_bindings: Vec<_> = bindings
            .iter()
            .map(|b| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(b.binding)
                    .descriptor_type(b.kind)
                    .descriptor_count(b.count)
                    .stage_flags(b.stages)
            })
            .collect();
        let set_layout = if heap_stages.is_some() || (native.is_some() && bindings.is_empty()) {
            vk::DescriptorSetLayout::null()
        } else {
            unsafe {
                device.create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&vk_bindings),
                    None,
                )
            }
            .map_err(|error| {
                validate::pipeline_failure(spec, "create_descriptor_set_layout", &[]);
                eprintln!("vk.pipeline_failure result={error:?}");
                Error::Pipeline
            })?
        };
        let push_ranges: Vec<_> = native
            .map(|_| {
                vk::PushConstantRange::default()
                    .stage_flags(stages_mask)
                    .offset(0)
                    .size(super::super::native::NATIVE_ROOT_BYTES)
            })
            .into_iter()
            .collect();
        let layouts: Vec<_> = (set_layout != vk::DescriptorSetLayout::null())
            .then_some(set_layout)
            .into_iter()
            .collect();
        let layout = if heap_stages.is_some() {
            vk::PipelineLayout::null()
        } else {
            match unsafe {
                device.create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&layouts)
                        .push_constant_ranges(&push_ranges),
                    None,
                )
            } {
                Ok(layout) => layout,
                Err(error) => {
                    validate::pipeline_failure(spec, "create_pipeline_layout", &[]);
                    eprintln!("vk.pipeline_failure result={error:?}");
                    unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                    return Err(Error::Pipeline);
                }
            }
        };
        let mut modules = Vec::new();
        let result = (|| {
            for (index, stage) in spec.stages.iter().enumerate() {
                if if stage.stage == vk::ShaderStageFlags::FRAGMENT {
                    fragment.is_some()
                } else {
                    pre_raster.is_some()
                } {
                    modules.push(vk::ShaderModule::null());
                    continue;
                }
                let code = heap_stages
                    .as_ref()
                    .map_or(stage.spirv, |stages| stages[index].words.as_ref());
                let module = unsafe {
                    device.create_shader_module(
                        &vk::ShaderModuleCreateInfo::default().code(code),
                        None,
                    )
                }
                .map_err(|error| {
                    validate::pipeline_failure(spec, "create_shader_module", &[]);
                    eprintln!(
                        "vk.pipeline_failure result={error:?} failed_stage={:?}",
                        stage.stage
                    );
                    Error::Shader
                })?;
                modules.push(module);
            }
            let rate_entries: Vec<_> = (0..16)
                .map(|i| vk::SpecializationMapEntry {
                    constant_id: 0x5652_0000 + i,
                    offset: i * 4,
                    size: 4,
                })
                .collect();
            let rate_data: Vec<_> = shading_rate
                .primitive_rates
                .iter()
                .flat_map(|v| v.to_ne_bytes())
                .collect();
            let rate_specialization = vk::SpecializationInfo::default()
                .map_entries(&rate_entries)
                .data(&rate_data);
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
                .zip(&modules)
                .zip(heap_infos.iter_mut())
                .zip(subgroup_infos.iter_mut())
                .filter(|(((s, _), _), _)| {
                    if s.stage == vk::ShaderStageFlags::FRAGMENT {
                        fragment.is_none()
                    } else {
                        pre_raster.is_none()
                    }
                })
                .map(|(((s, &m), mapping), subgroup)| {
                    let mut stage = vk::PipelineShaderStageCreateInfo::default()
                        .stage(s.stage)
                        .module(m)
                        .name(c"main")
                        .specialization_info(&rate_specialization);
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
            let mut multisample = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(samples)
                .sample_shading_enable(sample_shading)
                .min_sample_shading(if sample_shading { 1.0 } else { 0.0 })
                .sample_mask(&sample_mask[..samples.as_raw().div_ceil(32) as usize])
                .alpha_to_coverage_enable(spec.alpha_to_coverage);
            if fragment.is_some() {
                // GPL common state must match the FS library exactly. These
                // two varying values are supplied by dynamic commands instead.
                multisample = vk::PipelineMultisampleStateCreateInfo::default()
                    .rasterization_samples(vk::SampleCountFlags::TYPE_1);
            }
            let d = &spec.depth;
            let depth = vk::PipelineDepthStencilStateCreateInfo::default()
                .depth_test_enable(d.test)
                .depth_write_enable(d.write)
                .depth_compare_op(d.compare)
                .stencil_test_enable(d.stencil)
                .front(d.front)
                .back(d.back);
            let attachments: Vec<_> = spec.colors.iter().map(|c| c.blend).collect();
            let blend = vk::PipelineColorBlendStateCreateInfo::default()
                .attachments(&attachments)
                .blend_constants(spec.blend_constants)
                .logic_op_enable(spec.logic_op.is_some())
                .logic_op(spec.logic_op.unwrap_or(vk::LogicOp::COPY));
            let dynamic_states = if pre_raster.is_some() {
                let native = self.logical.native_graphics.as_ref().ok_or(Error::Phase)?;
                let mut states = native.raster_states();
                // The output subset shares multisample state with the fragment
                // subset; both declare the varying coverage controls dynamic.
                if fragment.is_some() {
                    for state in native.fragment_states() {
                        if !states.contains(&state) {
                            states.push(state);
                        }
                    }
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
                capture.write(&format!("{label}-state.txt"), format!("linked_pre={} linked_fs={}\nvertex_bindings={:?}\nvertex_attributes={:?}\ntopology={:?} restart={}\nraster={:?}\nnegative_one_to_one={}\ndepth={:?}\nsample_mask={:#x} alpha_to_coverage={} samples=TYPE_1\ncolors={:?}\nblend={:?}\nblend_constants={:?} logic_op={:?}\nformats=({:?},{:?})\nshading_rate={:?}\ndynamic={:?}\ndescriptors={:?}\n", pre_raster.is_some(),fragment.is_some(),spec.vertex_bindings,spec.vertex_attributes,spec.topology,spec.primitive_restart,spec.raster,spec.negative_one_to_one,spec.depth,spec.sample_mask,spec.alpha_to_coverage,colors,attachments,spec.blend_constants,spec.logic_op,spec.depth_format,spec.stencil_format,shading_rate,dynamic_states,spec.bindings).as_bytes())?;
                for (index, stage) in spec.stages.iter().enumerate() {
                    let words = heap_stages
                        .as_ref()
                        .map_or(stage.spirv, |s| s[index].words.as_ref());
                    capture.words(&label, stage.stage, words)?;
                }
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
                    validate::pipeline_failure(spec, "create_graphics_pipelines", &[]);
                    eprintln!("vk.pipeline_failure result={error:?}");
                    for pipeline in pipelines {
                        unsafe { device.destroy_pipeline(pipeline, None) };
                    }
                    Err(Error::Pipeline)
                }
            }
        })();
        for module in modules
            .into_iter()
            .filter(|module| *module != vk::ShaderModule::null())
        {
            unsafe { device.destroy_shader_module(module, None) };
        }
        let handle = match result {
            Ok(handle) => handle,
            Err(error) => {
                unsafe {
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(error);
            }
        };
        if let Some((id, capture)) = capture {
            if let Err(error) = capture.native(device, &format!("pipeline-{id}"), handle) {
                unsafe {
                    device.destroy_pipeline(handle, None);
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(error);
            }
        }
        Ok(Pipeline {
            handle,
            layout,
            set_layout,
            bindings,
            colors: spec.colors.iter().map(|c| c.format).collect(),
            depth: spec.depth_format,
            stencil: spec.stencil_format,
            vertex_bindings: spec.vertex_bindings.to_vec(),
            attributes: spec.vertex_attributes.to_vec(),
            restart: spec.primitive_restart,
            mesh,
            task,
            shading_rate,
            guest_primitive_rates: spec.shading_rate.primitive_rates,
            heap: heap_plan,
            pre_raster,
            fragment,
            depth_state: spec.depth,
            sample_mask: spec.sample_mask,
            alpha_to_coverage: spec.alpha_to_coverage,
            raster: spec.raster,
            negative_one_to_one: spec.negative_one_to_one,
            writes_sample_mask,
            native,
            stages: stages_mask,
            samples,
        })
    }
}

pub(super) fn uses_draw_parameters(words: &[u32]) -> bool {
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            return true;
        }
        if words[at] & 0xffff == 17 && count == 2 && words[at + 1] == 4427 {
            return true;
        }
        at += count;
    }
    false
}

fn requires_sample_shading(words: &[u32]) -> bool {
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            return true;
        }
        let decoration = match (words[at] & 0xffff, count) {
            (71, n) if n >= 3 => Some(&words[at + 2..at + count]),
            (72, n) if n >= 4 => Some(&words[at + 3..at + count]),
            _ => None,
        };
        // Sample interpolation, or BuiltIn SampleId / SamplePosition.
        if decoration.is_some_and(|d| {
            d[0] == 17 || (d[0] == 11 && d.get(1).is_some_and(|n| matches!(n, 18 | 19)))
        }) {
            return true;
        }
        at += count;
    }
    false
}

fn writes_sample_mask(words: &[u32]) -> bool {
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            return true;
        }
        // OpDecorate BuiltIn SampleMask; conservatively includes input use.
        if words[at] & 0xffff == 71 && count == 4 && words[at + 2] == 11 && words[at + 3] == 20 {
            return true;
        }
        at += count;
    }
    false
}
