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
    )
}
impl GameRenderer {
    pub fn install_graphics(&mut self, id: u64, spec: &GraphicsPipeline<'_>) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.pipelines.contains_key(&id) {
            return Err(Error::Phase);
        }
        let pipeline = self.build_graphics(spec).map_err(|error| {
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
            .build_graphics(spec, &self.logical.pipeline_cache)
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
    logical: std::sync::Arc<crate::gpu::logical::Logical>,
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
    ) -> Result<Pipeline, Error> {
        let (mesh, task, bindings) = self.validate_graphics(spec)?;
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
        if let Some(caps) = &self.logical.shading_rate {
            for encoded in spec.shading_rate.primitive_rates {
                let extent = vk::Extent2D {
                    width: 1 << ((encoded >> 2) & 3),
                    height: 1 << (encoded & 3),
                };
                if !caps.rates.contains(&extent) {
                    eprintln!("vk.pipeline_failure: unsupported primitive shading rate {extent:?}");
                    return Err(Error::Unsupported);
                }
            }
        }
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
        let set_layout = unsafe {
            device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&vk_bindings),
                None,
            )
        }
        .map_err(|error| {
            validate::pipeline_failure(spec, "create_descriptor_set_layout", &[]);
            eprintln!("vk.pipeline_failure result={error:?}");
            Error::Pipeline
        })?;
        let layout = match unsafe {
            device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]),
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
        };
        let mut modules = Vec::new();
        let result = (|| {
            for stage in spec.stages {
                let module = unsafe {
                    device.create_shader_module(
                        &vk::ShaderModuleCreateInfo::default().code(stage.spirv),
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
            let rate_data: Vec<_> = spec
                .shading_rate
                .primitive_rates
                .iter()
                .flat_map(|v| v.to_ne_bytes())
                .collect();
            let rate_specialization = vk::SpecializationInfo::default()
                .map_entries(&rate_entries)
                .data(&rate_data);
            let stages: Vec<_> = spec
                .stages
                .iter()
                .zip(&modules)
                .map(|(s, &m)| {
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(s.stage)
                        .module(m)
                        .name(c"main")
                        .specialization_info(&rate_specialization)
                })
                .collect();
            let vertex = vk::PipelineVertexInputStateCreateInfo::default()
                .vertex_binding_descriptions(spec.vertex_bindings)
                .vertex_attribute_descriptions(spec.vertex_attributes);
            let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
                .topology(spec.topology)
                .primitive_restart_enable(spec.primitive_restart);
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
            let sample_mask = [spec.sample_mask];
            let multisample = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(vk::SampleCountFlags::TYPE_1)
                .sample_mask(&sample_mask)
                .alpha_to_coverage_enable(spec.alpha_to_coverage);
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
            let dynamic = vk::PipelineDynamicStateCreateInfo::default()
                .dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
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
            let mut shading_rate = vk::PipelineFragmentShadingRateStateCreateInfoKHR::default()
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
                    .push_next(&mut shading_rate)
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
        for module in modules {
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
            shading_rate: spec.shading_rate,
            writes_sample_mask: spec
                .stages
                .iter()
                .any(|s| s.stage == vk::ShaderStageFlags::FRAGMENT && writes_sample_mask(s.spirv)),
        })
    }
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
