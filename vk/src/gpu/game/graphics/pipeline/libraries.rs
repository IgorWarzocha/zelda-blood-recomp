//! Explicit diagnostic policy, independent of executable pipeline ownership.
use super::*;
use crate::gpu::game::{
    graphics::{
        GraphicsShaderPart, heap,
        libraries::{Library, State},
    },
    native::NativePipelineOptions,
};
use std::sync::Arc;

impl GraphicsCompiler {
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub(super) fn linked_shader_libraries(
        &self,
        spec: &GraphicsPipeline<'_>,
        stages: Option<&[heap::Stage]>,
        native: Option<&NativePipelineOptions>,
        samples: vk::SampleCountFlags,
        sample_shading: bool,
        rates: [u32; 16],
        cache: &crate::gpu::pipeline_cache::PipelineCache,
        capture: Option<u64>,
    ) -> Result<(Option<Arc<Library>>, Option<Arc<Library>>), Error> {
        let enabled = self.logical.native_graphics.as_ref().is_some_and(|caps| {
            if native.is_some() {
                caps.diagnostic_native_gpl
            } else {
                caps.diagnostic_gpl
            }
        });
        if enabled && stages.is_none() {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("vk: native/portable GPL shader libraries unavailable without the required descriptor-heap push-data capability; retaining monolithic PSOs"));
        }
        let Some(stages) = stages.filter(|_| enabled) else {
            return Ok((None, None));
        };
        let state = State {
            native_abi: native.is_some(),
            subgroup32: native.map_or(vk::ShaderStageFlags::empty(), |n| n.subgroup32),
            samples,
            sample_shading,
            patch_points: native.map_or(0, |n| n.patch_control_points),
            depth: spec.depth_format,
            stencil: spec.stencil_format,
            specialization: native.map_or_else(|| Arc::from([]), |n| n.specialization.clone()),
        };
        let pre = self.shader_library_configured(
            GraphicsShaderPart::PreRaster,
            stages,
            rates,
            cache,
            capture,
            state.clone(),
            native.is_some_and(|options| options.cache_only),
        )?;
        let fragment = stages
            .iter()
            .any(|s| s.stage == vk::ShaderStageFlags::FRAGMENT)
            .then(|| {
                self.shader_library_configured(
                    GraphicsShaderPart::Fragment,
                    stages,
                    [0; 16],
                    cache,
                    capture,
                    state,
                    native.is_some_and(|options| options.cache_only),
                )
            })
            .transpose()?;
        Ok((Some(pre), fragment))
    }
}
