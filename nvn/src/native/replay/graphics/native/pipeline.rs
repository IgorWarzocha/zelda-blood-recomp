//! Exact native source specialisations share the real fixed-function recipe.
use super::*;

impl Executor {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn native_graphics_pipeline(
        &mut self,
        state: &Snapshot,
        primitive: i32,
        stages: &[Prepared],
        recipe: &recipe::Recipe,
        formats: &[v::Format],
        depth: v::Format,
        stencil: v::Format,
        bindings: &[v::VertexInputBindingDescription],
        attributes: &[v::VertexInputAttributeDescription],
        masks: &[u32; 8],
        shading: g::ShadingRateState,
        mesh: bool,
        samples: u32,
    ) -> Result<(u64, Option<g::NativeGraphicsState>), Error> {
        let dynamic = self.gpu.native_dynamic_graphics_supported();
        let draw_state = if dynamic {
            let (raster, depth_state) = self.graphics_fixed_state(
                state,
                super::super::enums::topology(primitive)?,
                depth,
                stencil,
                mesh,
            )?;
            Some(g::NativeGraphicsState {
                raster,
                depth: depth_state,
                sample_mask: state.sample_mask,
                alpha_to_coverage: state.alpha_to_coverage,
                negative_one_to_one: self.depth_minus_w,
                blend_constants: state.blend_color,
            })
        } else {
            None
        };
        let caps = self.gpu.native_capabilities();
        let flags = recipe.flags;
        let options = vk::NativePipelineOptions {
            rasterization_samples: samples,
            subgroup32: caps.subgroup32_stages & flags,
            patch_control_points: if flags.intersects(
                v::ShaderStageFlags::TESSELLATION_CONTROL
                    | v::ShaderStageFlags::TESSELLATION_EVALUATION,
            ) {
                state.patch_size
            } else {
                0
            },
        };
        let key = key::graphics(
            state,
            primitive,
            recipe,
            formats,
            depth,
            stencil,
            bindings,
            attributes,
            masks,
            shading,
            mesh,
            options,
            native_shader::pipeline::Device::new(caps, dynamic, self.gpu.supports_provoking_last()),
            self.depth_minus_w,
        );
        if let Some(&id) = self.native_pipelines.get(&key) {
            return Ok((id, draw_state));
        }
        let id = self.id()?;
        let code = stages
            .iter()
            .map(|stage| g::PreparationShaderStage {
                stage: native_shader::flags(stage.artifact.stage),
                spirv: stage.artifact.spirv.clone(),
            })
            .collect();
        let job = self.graphics_pipeline_state(
            id,
            state,
            primitive,
            code,
            &recipe.declarations,
            formats,
            depth,
            stencil,
            bindings,
            attributes,
            self.depth_minus_w,
            mesh,
            masks,
            shading,
        )?;
        eprintln!(
            "nvn: original Ampere graphics pipeline create id={id} stages={flags:?} sources={:02x?} samples={samples} dynamic_fixed={dynamic}",
            stages
                .iter()
                .map(|stage| stage.identity)
                .collect::<Vec<_>>()
        );
        job.with_spec(|spec| self.gpu.install_native_graphics(id, spec, options))
            .map_err(Error::Renderer)?;
        self.native_pipelines.insert(key, id);
        self.native_pipeline_counts[1] += 1;
        eprintln!(
            "nvn: original Ampere graphics pipeline ready id={id} stages={flags:?} mesh={mesh}; not gameplay acceptance"
        );
        Ok((id, draw_state))
    }
}

pub(super) fn final_selector(stages: &[Prepared]) -> shading_rate::Selector {
    stages
        .iter()
        .filter_map(|stage| match stage.artifact.stage {
            n::Stage::Mesh => Some((4, stage)),
            n::Stage::Geometry => Some((3, stage)),
            n::Stage::TessEval => Some((2, stage)),
            n::Stage::Vertex => Some((1, stage)),
            _ => None,
        })
        .max_by_key(|(rank, _)| *rank)
        .map_or(shading_rate::Selector::DefaultZero, |(_, stage)| {
            if stage.artifact.interface.writes_shading_rate {
                shading_rate::selector_words(&stage.artifact.spirv)
            } else {
                shading_rate::Selector::DefaultZero
            }
        })
}

pub(super) fn mesh_primitive(stages: &[Prepared]) -> Result<i32, Error> {
    let stage = stages
        .iter()
        .find(|stage| stage.artifact.stage == n::Stage::Mesh)
        .ok_or(Error::Argument)?;
    let words = &stage.artifact.spirv;
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            return Err(Error::Argument);
        }
        if words[at] & 0xffff == 16 && count >= 3 {
            match words[at + 2] {
                27 => return Ok(0),   // OutputPoints
                5269 => return Ok(1), // OutputLinesEXT
                5298 => return Ok(4), // OutputTrianglesEXT
                _ => (),
            }
        }
        at += count;
    }
    Err(Error::Unsupported(
        "native mesh artifact has no output topology execution mode".into(),
    ))
}
