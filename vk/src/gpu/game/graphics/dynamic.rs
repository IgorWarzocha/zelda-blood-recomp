//! Capability-gated native PSOs consume current fixed state at the draw boundary.
use super::{super::GameRenderer, NativeGraphicsState};
use crate::{Error, gpu::game::native::Invocation};
use ash::vk;

impl GameRenderer {
    pub fn native_dynamic_output_supported(&self) -> bool {
        let supported = self
            .logical
            .native_graphics
            .as_ref()
            .is_some_and(|n| n.output_supported());
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| eprintln!(
            "vk: native dynamic colour output supported={supported}; blend enables/equations/write masks and logic operations supplied per draw, formats remain baked, unsupported devices retain exact output PSOs"
        ));
        supported
    }

    pub fn native_dynamic_graphics_supported(&self) -> bool {
        let supported = self.logical.native_graphics.is_some();
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| eprintln!(
            "vk: native monolithic dynamic fixed-state reuse supported={supported}; raster/depth/stencil/sample-mask/coverage/clip/blend constants supplied per draw, unsupported devices retain baked PSOs"
        ));
        supported
    }

    pub(in crate::gpu::game::graphics) fn validate_native_dynamic_state(
        &self,
        id: u64,
        invocation: Option<&Invocation<'_>>,
    ) -> Result<(), Error> {
        let pipeline = self.graphics.pipelines.get(&id).ok_or(Error::Missing)?;
        let state = invocation.and_then(|invocation| invocation.state);
        if pipeline.dynamic_native != state.is_some() {
            eprintln!(
                "vk: native dynamic-state contract mismatch pipeline={id} required={} supplied={}",
                pipeline.dynamic_native,
                state.is_some()
            );
            return Err(Error::Phase);
        }
        let Some(state) = state else {
            return Ok(());
        };
        if self.native_dynamic_output_supported() != state.output.is_some() {
            eprintln!("vk: native output-state contract mismatch pipeline={id}");
            return Err(Error::Phase);
        }
        if let Some(output) = &state.output {
            output.validate(&self.logical, &pipeline.colors, pipeline.blend_formats)?;
        }
        self.validate_current_native_state(state, pipeline.depth, pipeline.stencil)
    }

    fn validate_current_native_state(
        &self,
        state: &NativeGraphicsState,
        depth_format: vk::Format,
        stencil_format: vk::Format,
    ) -> Result<(), Error> {
        let r = &state.raster;
        let limits = &self.logical.limits;
        if !r.line_width.is_finite()
            || r.line_width < limits.line_width_range[0]
            || r.line_width > limits.line_width_range[1]
            || r.depth_bias
                .is_some_and(|bias| !bias.iter().all(|v| v.is_finite()))
            || (r.provoking_vertex_last && !self.logical.provoking_last)
            || (state.negative_one_to_one && !self.logical.depth_clip_control)
            || (r.depth_clamp && self.logical.core_features.depth_clamp == 0)
            || (r.polygon != vk::PolygonMode::FILL
                && self.logical.core_features.fill_mode_non_solid == 0)
            || (r.line_width != 1.0 && self.logical.core_features.wide_lines == 0)
            || (r.depth_bias.is_some_and(|bias| bias[1] != 0.0)
                && self.logical.core_features.depth_bias_clamp == 0)
        {
            eprintln!("vk: unsupported current native raster state {state:?}");
            return Err(Error::Unsupported);
        }
        if (state.depth.test && depth_format == vk::Format::UNDEFINED)
            || (state.depth.stencil && stencil_format == vk::Format::UNDEFINED)
        {
            return Err(Error::Pipeline);
        }
        Ok(())
    }
}
