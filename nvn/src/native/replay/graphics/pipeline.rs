use super::{Error, Executor, enums, state::Snapshot};
use vk::graphics::{self as g, api as v};

impl Executor {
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
        let (colors, logic_op) = self.graphics_output_state(state, color_formats, output_masks)?;
        let (raster, depth) =
            self.graphics_fixed_state(state, topology, depth_format, stencil_format, mesh)?;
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
            depth,
            colors,
            depth_format,
            stencil_format,
            logic_op,
            blend_constants: state.blend_color,
        })
    }

    pub(super) fn graphics_output_state(
        &self,
        state: &Snapshot,
        color_formats: &[v::Format],
        output_masks: &[u32],
    ) -> Result<(Vec<g::ColorState>, Option<v::LogicOp>), Error> {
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
        Ok((
            colors,
            if (state.color >> 8) & 15 == 3 {
                None
            } else {
                Some(v::LogicOp::from_raw(((state.color >> 8) & 15) as i32))
            },
        ))
    }
}
