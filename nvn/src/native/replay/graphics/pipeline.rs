use super::{
    Error, Executor, enums, shaders::Shaders, state::Snapshot, targets::Targets, vertex::Vertices,
};
use vk::graphics::{self as g, api as v};

impl Executor {
    pub(super) fn graphics_pipeline(
        &mut self,
        state: &Snapshot,
        primitive: i32,
        shaders: &Shaders,
        targets: &Targets,
        vertex: &Vertices,
    ) -> Result<u64, Error> {
        let topology = enums::topology(primitive)?;
        let mesh = shaders
            .stages
            .iter()
            .any(|s| s.shader.stage == shader::Stage::Mesh);
        let key = format!(
            "{:?}/{primitive}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{}",
            shaders
                .stages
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
            vertex.bindings,
            vertex.attributes,
            targets.color_formats,
            targets.depth_format,
            targets.stencil_format,
            self.depth_minus_w
        )
        .into_bytes();
        if let Some(&id) = self.graphics.pipelines.get(&key) {
            return Ok(id);
        }
        let mut colors = Vec::new();
        for (slot, &format) in targets.color_formats.iter().enumerate() {
            let blend = state.blend[slot];
            let written = shaders
                .stages
                .iter()
                .find(|s| s.shader.stage == shader::Stage::Fragment)
                .filter(|s| s.shader.outputs.mask & (1 << slot) != 0)
                .map_or(0, |s| (s.shader.fragment_output_map >> (slot * 4)) & 15);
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
        let code: Vec<_> = shaders
            .stages
            .iter()
            .map(|s| super::shaders::remap(&s.shader.spirv, s.binding_offset))
            .collect::<Result<_, _>>()?;
        let stages: Vec<_> = shaders
            .stages
            .iter()
            .zip(&code)
            .map(|(s, code)| g::ShaderStage {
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
        let id = self.id()?;
        let started = std::time::Instant::now();
        eprintln!(
            "nvn: graphics pipeline create id={id}, stages={}, mesh={mesh}",
            stages.len()
        );
        self.gpu
            .install_graphics(
                id,
                &g::GraphicsPipeline {
                    sample_mask: state.sample_mask,
                    alpha_to_coverage: state.alpha_to_coverage,
                    negative_one_to_one: self.depth_minus_w,
                    stages: &stages,
                    bindings: &shaders.declared,
                    vertex_bindings: &vertex.bindings,
                    vertex_attributes: &vertex.attributes,
                    topology,
                    primitive_restart: !mesh && state.restart.is_some(),
                    raster,
                    depth: g::DepthState {
                        test: d & 1 != 0 && targets.depth_format != v::Format::UNDEFINED,
                        write: d & 2 != 0 && targets.depth_format != v::Format::UNDEFINED,
                        compare: enums::compare((d >> 2) & 15)?,
                        stencil: d & 64 != 0 && targets.stencil_format != v::Format::UNDEFINED,
                        front,
                        back,
                    },
                    colors: &colors,
                    depth_format: targets.depth_format,
                    stencil_format: targets.stencil_format,
                    logic_op: if (state.color >> 8) & 15 == 3 {
                        None
                    } else {
                        Some(v::LogicOp::from_raw(((state.color >> 8) & 15) as i32))
                    },
                    blend_constants: state.blend_color,
                },
            )
            .map_err(Error::Renderer)?;
        self.graphics.pipelines.insert(key, id);
        eprintln!(
            "nvn: graphics pipeline ready id={id}, elapsed_ms={}",
            started.elapsed().as_millis()
        );
        Ok(id)
    }
}
