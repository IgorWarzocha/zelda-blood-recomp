use super::{
    Error, Executor, enums, shaders::Shaders, state::Snapshot, targets::Targets, vertex::Vertices,
};
use vk::graphics::{self as g, api as v};

/// Native compilation consumes code/reflection, not guest resource bindings.
pub(super) struct PipelineStage<'a> {
    pub shader: &'a shader::TranslatedShader,
    pub binding_offset: u32,
    pub native_counts: &'a [super::super::bindless::Count],
}

impl Executor {
    pub(super) fn graphics_pipeline(
        &mut self,
        state: &Snapshot,
        primitive: i32,
        shaders: &Shaders,
        targets: &Targets,
        vertex: &Vertices,
    ) -> Result<u64, Error> {
        let stages: Vec<_> = shaders
            .stages
            .iter()
            .map(|s| PipelineStage {
                shader: &s.shader,
                binding_offset: s.binding_offset,
                native_counts: &s.native_counts,
            })
            .collect();
        let id = self.graphics_pipeline_parts(
            state,
            primitive,
            &stages,
            &shaders.declared,
            &targets.color_formats,
            targets.depth_format,
            targets.stencil_format,
            &vertex.bindings,
            &vertex.attributes,
            self.depth_minus_w,
        )?;
        // Native-equivalent shaders can have different full Answers today and
        // diverge after a compiler change. Capture the actual ordered request
        // combination even when the compiled pipeline itself was a cache hit.
        self.record_graphics_recipe(
            id,
            state,
            primitive,
            &stages,
            &targets.color_formats,
            targets.depth_format,
            targets.stencil_format,
            &vertex.bindings,
            &vertex.attributes,
            self.depth_minus_w,
        )?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn graphics_pipeline_parts(
        &mut self,
        state: &Snapshot,
        primitive: i32,
        shaders: &[PipelineStage<'_>],
        declared: &[g::DescriptorBinding],
        color_formats: &[v::Format],
        depth_format: v::Format,
        stencil_format: v::Format,
        vertex_bindings: &[v::VertexInputBindingDescription],
        vertex_attributes: &[v::VertexInputAttributeDescription],
        negative_one_to_one: bool,
    ) -> Result<u64, Error> {
        let key = self.graphics_pipeline_key(
            state,
            primitive,
            shaders,
            declared,
            color_formats,
            depth_format,
            stencil_format,
            vertex_bindings,
            vertex_attributes,
            negative_one_to_one,
        )?;
        if let Some(&id) = self.graphics_pipelines.get(&key) {
            return Ok(id);
        }
        let id = self.id()?;
        let job = self.graphics_pipeline_description(
            id,
            state,
            primitive,
            shaders,
            declared,
            color_formats,
            depth_format,
            stencil_format,
            vertex_bindings,
            vertex_attributes,
            negative_one_to_one,
        )?;
        let started = std::time::Instant::now();
        eprintln!(
            "nvn: graphics pipeline create id={id}, stages={}, phase={}",
            job.stages.len(),
            if self.preparation.is_some() {
                "preparing"
            } else {
                "interactive"
            }
        );
        job.with_spec(|spec| self.gpu.install_graphics(id, spec))
            .map_err(Error::Renderer)?;
        self.graphics_pipelines.insert(key, id);
        eprintln!(
            "nvn: graphics pipeline ready id={id}, elapsed_ms={}",
            started.elapsed().as_millis()
        );
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn graphics_pipeline_key(
        &self,
        state: &Snapshot,
        primitive: i32,
        shaders: &[PipelineStage<'_>],
        declared: &[g::DescriptorBinding],
        color_formats: &[v::Format],
        depth_format: v::Format,
        stencil_format: v::Format,
        vertex_bindings: &[v::VertexInputBindingDescription],
        vertex_attributes: &[v::VertexInputAttributeDescription],
        negative_one_to_one: bool,
    ) -> Result<Vec<u8>, Error> {
        if shaders.iter().any(|s| !s.native_counts.is_empty())
            && !self.gpu.native_bindless_supported()
        {
            return Err(Error::Unsupported("native graphics recipe requires runtimeDescriptorArray, sampledImageArrayNonUniformIndexing and nullDescriptor".into()));
        }
        let native_limit = self.gpu.native_sampled_descriptor_limit();
        for stage in shaders {
            let flags = match stage.shader.stage {
                shader::Stage::Vertex => v::ShaderStageFlags::VERTEX,
                shader::Stage::Fragment => v::ShaderStageFlags::FRAGMENT,
                shader::Stage::Task => v::ShaderStageFlags::TASK_EXT,
                shader::Stage::Mesh => v::ShaderStageFlags::MESH_EXT,
                _ => v::ShaderStageFlags::empty(),
            };
            let sampled = declared
                .iter()
                .filter(|b| {
                    b.stages.intersects(flags)
                        && matches!(
                            b.kind,
                            v::DescriptorType::COMBINED_IMAGE_SAMPLER
                                | v::DescriptorType::SAMPLED_IMAGE
                        )
                })
                .try_fold(0u32, |n, b| n.checked_add(b.count))
                .ok_or(Error::Argument)?;
            if sampled > native_limit {
                return Err(Error::Unsupported(format!(
                    "native sampled descriptor count {sampled} exceeds physical per-stage/set limit {native_limit}"
                )));
            }
        }
        enums::topology(primitive)?;
        let mut key = format!(
            "{:?}/{primitive}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{}",
            shaders
                .iter()
                .map(|s| s.shader.cache_key)
                .collect::<Vec<_>>(),
            (
                &state.blend,
                state.color,
                state.channel_mask,
                state.polygon,
                state.depth,
                state.sample_mask,
                state.alpha_to_coverage,
                state.line_width,
            ),
            state.stencil,
            (state.depth_clamp, state.discard, state.restart.is_some()),
            state.polygon_offset,
            state.blend_color,
            vertex_bindings,
            vertex_attributes,
            color_formats,
            depth_format,
            stencil_format,
            negative_one_to_one
        )
        .into_bytes();
        let selected = super::shading_rate::shader_selected(shaders.iter().map(|s| s.shader));
        let (rate, _) = state.shading_rate.native(selected)?;
        key.extend_from_slice(&rate.combiner.as_raw().to_le_bytes());
        for value in rate.primitive_rates {
            key.extend_from_slice(&value.to_le_bytes());
        }
        // Runtime arrays have ordinary fully-bound, count-specialized layouts.
        // The same shader with a new table cardinality is a different pipeline.
        for binding in declared {
            key.extend_from_slice(&binding.binding.to_le_bytes());
            key.extend_from_slice(&binding.kind.as_raw().to_le_bytes());
            key.extend_from_slice(&binding.count.to_le_bytes());
            key.extend_from_slice(&binding.stages.as_raw().to_le_bytes());
        }
        Ok(key)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn graphics_pipeline_description(
        &self,
        id: u64,
        state: &Snapshot,
        primitive: i32,
        shaders: &[PipelineStage<'_>],
        declared: &[g::DescriptorBinding],
        color_formats: &[v::Format],
        depth_format: v::Format,
        stencil_format: v::Format,
        vertex_bindings: &[v::VertexInputBindingDescription],
        vertex_attributes: &[v::VertexInputAttributeDescription],
        negative_one_to_one: bool,
    ) -> Result<g::GraphicsPipelinePreparation, Error> {
        let mesh = shaders
            .iter()
            .any(|s| s.shader.stage == shader::Stage::Mesh);
        let output_masks: Vec<_> = (0..color_formats.len())
            .map(|slot| {
                shaders
                    .iter()
                    .find(|s| s.shader.stage == shader::Stage::Fragment)
                    .filter(|s| s.shader.outputs.mask & (1 << slot) != 0)
                    .map_or(0, |s| (s.shader.fragment_output_map >> (slot * 4)) & 15)
            })
            .collect();
        let mut code: Vec<_> = shaders
            .iter()
            .map(|s| super::shaders::remap(&s.shader.spirv, s.binding_offset))
            .collect::<Result<_, _>>()?;
        if let (Some(vertex), Some(fragment)) = (
            shaders
                .iter()
                .position(|s| s.shader.stage == shader::Stage::Vertex),
            shaders
                .iter()
                .position(|s| s.shader.stage == shader::Stage::Fragment),
        ) {
            let missing =
                super::interface::missing(shaders[vertex].shader, shaders[fragment].shader)?;
            if missing != 0 {
                code[vertex] = super::interface::lower(
                    &code[vertex],
                    missing,
                    &shaders[fragment].shader.inputs,
                )?;
                eprintln!(
                    "nvn: linked unwritten vertex attributes to native outputs: vertex={:?} fragment={:?} locations={missing:#010x}; NVN raw-word defaults (0,0,0,1.0f bits)",
                    shaders[vertex].shader.cache_key, shaders[fragment].shader.cache_key
                );
            }
        }
        let stages: Vec<_> = shaders
            .iter()
            .zip(code)
            .map(|(s, code)| g::PreparationShaderStage {
                stage: match s.shader.stage {
                    shader::Stage::Vertex => v::ShaderStageFlags::VERTEX,
                    shader::Stage::Fragment => v::ShaderStageFlags::FRAGMENT,
                    shader::Stage::Task => v::ShaderStageFlags::TASK_EXT,
                    shader::Stage::Mesh => v::ShaderStageFlags::MESH_EXT,
                    _ => v::ShaderStageFlags::empty(),
                },
                spirv: code,
            })
            .collect();
        let shading_rate = state
            .shading_rate
            .native(super::shading_rate::shader_selected(
                shaders.iter().map(|s| s.shader),
            ))?
            .0;
        self.graphics_pipeline_state(
            id,
            state,
            primitive,
            stages,
            declared,
            color_formats,
            depth_format,
            stencil_format,
            vertex_bindings,
            vertex_attributes,
            negative_one_to_one,
            mesh,
            &output_masks,
            shading_rate,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn graphics_pipeline_state(
        &self,
        id: u64,
        state: &Snapshot,
        primitive: i32,
        stages: Vec<g::PreparationShaderStage>,
        declared: &[g::DescriptorBinding],
        color_formats: &[v::Format],
        depth_format: v::Format,
        stencil_format: v::Format,
        vertex_bindings: &[v::VertexInputBindingDescription],
        vertex_attributes: &[v::VertexInputAttributeDescription],
        negative_one_to_one: bool,
        mesh: bool,
        output_masks: &[u32],
        shading_rate: g::ShadingRateState,
    ) -> Result<g::GraphicsPipelinePreparation, Error> {
        let topology = enums::topology(primitive)?;
        let mut colors = Vec::new();
        for (slot, &format) in color_formats.iter().enumerate() {
            let blend = state.blend[slot];
            let written = output_masks.get(slot).copied().unwrap_or(0);
            let mask = if format == v::Format::UNDEFINED {
                0
            } else {
                ((state.channel_mask >> (slot * 4)) & 15) & written
            };
            colors.push(g::ColorState {
                format,
                blend: v::PipelineColorBlendAttachmentState::default()
                    .blend_enable(state.color & (1 << slot) != 0)
                    .src_color_blend_factor(enums::blend_factor((blend >> 3) & 127)?)
                    .dst_color_blend_factor(enums::blend_factor((blend >> 10) & 127)?)
                    .src_alpha_blend_factor(enums::blend_factor((blend >> 17) & 127)?)
                    .dst_alpha_blend_factor(enums::blend_factor((blend >> 24) & 127)?)
                    .color_blend_op(enums::blend_op((blend >> 31) & 7)?)
                    .alpha_blend_op(enums::blend_op((blend >> 34) & 7)?)
                    .color_write_mask(v::ColorComponentFlags::from_raw(mask)),
            });
        }
        let d = state.depth;
        let front = v::StencilOpState::default()
            .compare_op(enums::compare((d >> 7) & 15)?)
            .fail_op(enums::stencil((d >> 15) & 15)?)
            .pass_op(enums::stencil((d >> 19) & 15)?)
            .depth_fail_op(enums::stencil((d >> 23) & 15)?)
            .compare_mask(state.stencil[0][0])
            .write_mask(state.stencil[0][1])
            .reference(state.stencil[0][2]);
        let back = v::StencilOpState::default()
            .compare_op(enums::compare((d >> 11) & 15)?)
            .fail_op(enums::stencil((d >> 27) & 15)?)
            .pass_op(enums::stencil((d >> 31) & 15)?)
            .depth_fail_op(enums::stencil((d >> 35) & 15)?)
            .compare_mask(state.stencil[1][0])
            .write_mask(state.stencil[1][1])
            .reference(state.stencil[1][2]);
        let polygon = (state.polygon >> 3) & 3;
        if polygon > 2 {
            return Err(Error::Unsupported("NVN polygon mode".into()));
        }
        let offset_mask = (state.polygon >> 5) & 7;
        let offset = offset_mask
            & match topology {
                v::PrimitiveTopology::POINT_LIST => 1,
                v::PrimitiveTopology::LINE_LIST
                | v::PrimitiveTopology::LINE_STRIP
                | v::PrimitiveTopology::LINE_LIST_WITH_ADJACENCY
                | v::PrimitiveTopology::LINE_STRIP_WITH_ADJACENCY => 2,
                _ => 1 << polygon,
            }
            != 0;
        let raster = g::RasterState {
            polygon: v::PolygonMode::from_raw(2 - polygon as i32),
            cull: v::CullModeFlags::from_raw(state.polygon & 3),
            front: if state.polygon & 4 != 0 {
                v::FrontFace::COUNTER_CLOCKWISE
            } else {
                v::FrontFace::CLOCKWISE
            },
            depth_clamp: state.depth_clamp,
            discard: state.discard,
            depth_bias: offset.then_some(state.polygon_offset),
            line_width: state.line_width,
            provoking_vertex_last: !mesh && self.gpu.supports_provoking_last(),
        };
        Ok(g::GraphicsPipelinePreparation {
            id,
            native_shader_parts: true,
            shading_rate,
            sample_mask: state.sample_mask,
            alpha_to_coverage: state.alpha_to_coverage,
            negative_one_to_one,
            stages,
            bindings: declared.to_vec(),
            vertex_bindings: vertex_bindings.to_vec(),
            vertex_attributes: vertex_attributes.to_vec(),
            topology,
            primitive_restart: !mesh && state.restart.is_some(),
            raster,
            depth: g::DepthState {
                test: d & 1 != 0 && depth_format != v::Format::UNDEFINED,
                write: d & 2 != 0 && depth_format != v::Format::UNDEFINED,
                compare: enums::compare((d >> 2) & 15)?,
                stencil: d & 64 != 0 && stencil_format != v::Format::UNDEFINED,
                front,
                back,
            },
            colors,
            depth_format,
            stencil_format,
            logic_op: if (state.color >> 8) & 15 == 3 {
                None
            } else {
                Some(v::LogicOp::from_raw(((state.color >> 8) & 15) as i32))
            },
            blend_constants: state.blend_color,
        })
    }
}
