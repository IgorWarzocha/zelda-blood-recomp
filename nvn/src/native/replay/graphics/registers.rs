//! Fixed-state patches preserve inherited fields and NVN's coupled viewport depth.
use super::Executor;
use crate::recording::GraphicsRegisters;

impl Executor {
    pub(in crate::native::replay) fn apply_graphics_registers(
        &mut self,
        patch: &GraphicsRegisters,
    ) {
        let state = &mut self.graphics.snapshot;
        macro_rules! set {
            ($($field:ident),* $(,)?) => { $(
                if let Some(value) = patch.$field { state.$field = value; }
            )* };
        }
        set!(
            color,
            channel_mask,
            polygon,
            depth,
            point_size,
            alpha_ref,
            sample_mask,
            line_width,
            patch_size,
            alpha_to_coverage,
            attributes,
            streams,
            polygon_offset,
            blend_color,
            depth_clamp,
            discard,
            render,
            condition,
            restart,
            geometry_mode
        );
        for (field, value) in state.blend.iter_mut().zip(&patch.blend) {
            if let Some(value) = value {
                *field = *value;
            }
        }
        for (field, value) in state.vertices.iter_mut().zip(&patch.vertices) {
            if let Some(value) = value {
                *field = *value;
            }
        }
        for (face, values) in state.stencil.iter_mut().zip(&patch.stencil) {
            for (field, value) in face.iter_mut().zip(values) {
                if let Some(value) = value {
                    *field = *value;
                }
            }
        }
        if let Some(depth) = patch.depth_range {
            state.depth_range = depth;
            if let Some(viewport) = &mut state.viewport {
                viewport.near = depth[0];
                viewport.far = depth[1];
            }
        }
        if let Some(mut viewport) = patch.viewport {
            viewport.near = state.depth_range[0];
            viewport.far = state.depth_range[1];
            state.viewport = Some(viewport);
        }
        if let Some(scissor) = patch.scissor {
            state.scissor = Some(scissor);
        }
        for (field, value) in state.shading_rate.palettes.iter_mut().zip(&patch.palettes) {
            if let Some(value) = value {
                *field = *value;
            }
        }
        if let Some(value) = patch.shading_rate_viewport {
            state.shading_rate.viewport = value;
        }
    }
}
