//! Exact native source specialisations share the real fixed-function recipe.
use super::*;
#[path = "capture_spirv.rs"]
mod capture_spirv;
#[path = "fragment_capture.rs"]
mod fragment_capture;
#[path = "output_capture.rs"]
mod output_capture;

type CapturedModules = (Arc<[u32]>, Arc<[u32]>);

struct ProductWords(Arc<native_shader::metadata::Product>);

impl g::ShaderWordSource for ProductWords {
    fn words(&self) -> &[u32] {
        &self.0.artifact.spirv
    }
}

pub(super) fn glyph_capture_selected(stages: &[Prepared]) -> bool {
    const VERTEX: [u8; 32] = [
        0xe1, 0x61, 0x8e, 0x54, 0x5e, 0xe1, 0x7f, 0x86, 0x54, 0xce, 0xec, 0x43, 0x06, 0xca, 0xac,
        0x63, 0xf0, 0x35, 0x97, 0x6d, 0x66, 0x57, 0x04, 0x0d, 0x62, 0xc1, 0x25, 0xe0, 0x2a, 0x52,
        0x93, 0xce,
    ];
    const FRAGMENT: [u8; 32] = [
        0x64, 0x7b, 0xbb, 0x74, 0xb5, 0xac, 0x33, 0xea, 0x84, 0x44, 0xae, 0x17, 0xd3, 0x4c, 0x25,
        0xbf, 0x26, 0x08, 0xbe, 0x57, 0xc9, 0x10, 0x69, 0xdb, 0x15, 0x23, 0xa6, 0x84, 0xd3, 0xc6,
        0xd5, 0x2f,
    ];
    stages.len() == 2
        && stages
            .iter()
            .any(|stage| stage.artifact.stage == n::Stage::Vertex && stage.identity == VERTEX)
        && stages
            .iter()
            .any(|stage| stage.artifact.stage == n::Stage::Fragment && stage.identity == FRAGMENT)
}

impl Executor {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn native_graphics_pipeline(
        &mut self,
        runtime: &Runtime,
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
        capture_address: Option<u64>,
    ) -> Result<(u64, Option<g::NativeGraphicsState>, Option<CapturedModules>), Error> {
        if capture_address.is_some() && (mesh || !glyph_capture_selected(stages)) {
            return Err(Error::FrameDump(
                "shader output capture requires the exact glyph vertex/fragment pair".into(),
            ));
        }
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
        let mut options = vk::NativePipelineOptions {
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
            ..Default::default()
        };
        let base = key::graphics(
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
            &options,
            native_shader::pipeline::Device::new(caps, dynamic, self.gpu.supports_provoking_last()),
            self.depth_minus_w,
        );
        let state_specialization: Arc<[_]> = stages
            .iter()
            .map(|stage| stage.state_specialization.clone())
            .collect();
        options.specialization = self
            .native_pipelines
            .specialize(&base, state_specialization)?;
        let key = base
            .clone()
            .with_specialization(options.specialization.clone());
        let mut generic = None;
        if capture_address.is_none() {
            self.native_pipelines
                .poll_required(&mut self.gpu, &mut self.native_pipeline_counts)?;
            self.native_pipelines.poll_variants(&mut self.gpu)?;
            if let Some(&id) = self.native_pipelines.get(&key) {
                return Ok((id, draw_state, None));
            }
            generic = self.native_pipelines.get(&base).copied();
            if let Some(id) = generic {
                if !self.native_pipelines.wants_variant(&key) {
                    return Ok((id, draw_state, None));
                }
            }
        }
        // Reserve real scheduler capacity before retaining any stage products.
        // A permit is released automatically if recipe construction fails.
        let required = if capture_address.is_none() && generic.is_none() {
            Some(
                self.native_pipelines
                    .reserve_required(&mut self.gpu, &base)?,
            )
        } else {
            None
        };
        let permit = if capture_address.is_none() && generic.is_some() {
            self.native_pipelines.reserve_variant(&mut self.gpu, &key)?
        } else {
            None
        };
        if let Some(id) = generic {
            if permit.is_none() {
                return Ok((id, draw_state, None));
            }
        }
        let id = match generic {
            Some(id) => id,
            None => self.id()?,
        };
        let mut captured_vertex = None;
        let mut captured_fragment = None;
        let code = stages
            .iter()
            .map(|stage| {
                let spirv = match (capture_address, stage.artifact.stage) {
                    (Some(address), n::Stage::Vertex) => {
                        let words: Arc<[u32]> =
                            output_capture::instrument(&stage.artifact.spirv, address)?.into();
                        captured_vertex = Some(words.clone());
                        words.into()
                    }
                    (Some(address), n::Stage::Fragment) => {
                        let address = address
                            .checked_add(output_capture::BUFFER_BYTES)
                            .ok_or(Error::Argument)?;
                        let words: Arc<[u32]> =
                            fragment_capture::instrument(&stage.artifact.spirv, address)?.into();
                        captured_fragment = Some(words.clone());
                        words.into()
                    }
                    _ => g::ShaderWords::retain(ProductWords(stage.product.clone())),
                };
                Ok(g::PreparationShaderStage {
                    stage: native_shader::flags(stage.artifact.stage),
                    spirv,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mut job = self.graphics_pipeline_state(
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
        if let Some(permit) = required {
            let mut probe_options = options.clone();
            probe_options.specialization = Arc::from([]);
            probe_options.cache_only = true;
            match job.with_spec(|spec| self.gpu.install_native_graphics(id, spec, probe_options)) {
                Ok(()) => {
                    drop(permit);
                    self.native_pipelines.insert(base, id);
                    self.native_pipeline_counts[1] += 1;
                    eprintln!(
                        "nvn: required native graphics cache READY id={id}; owner-installed without cold compilation"
                    );
                    return Ok((id, draw_state, None));
                }
                Err(vk::Error::PipelineCompileRequired) => {}
                Err(error) => return Err(Error::Renderer(error)),
            }
            let words = stages.iter().map(|stage| stage.artifact.spirv.len()).sum();
            self.reclaim_required_pipeline_headroom(
                runtime,
                platform::memory::CompilationPermit::driver_headroom(words),
            )?;
            let signal = self
                .native_pipelines
                .submit_required(permit, base, job, options)?;
            return Err(Error::NativeCompilationPending(signal));
        }
        if generic.is_none() {
            eprintln!(
                "nvn: original Ampere graphics pipeline create id={id} stages={flags:?} sources={:02x?} samples={samples} dynamic_fixed={dynamic}",
                stages
                    .iter()
                    .map(|stage| stage.identity)
                    .collect::<Vec<_>>()
            );
            let install_options = options.clone();
            job.with_spec(|spec| self.gpu.install_native_graphics(id, spec, install_options))
                .map_err(Error::Renderer)?;
            // A capture embeds one leased BDA. It must never enter the reusable
            // recipe cache or survive as an executable choice for another draw.
            eprintln!(
                "nvn: private glyph shader-output pipeline id={id} address={capture_address:?}; no normal artifact/cache identity changed"
            );
            self.native_pipeline_counts[1] += 1;
            eprintln!(
                "nvn: original Ampere graphics pipeline ready id={id} stages={flags:?} mesh={mesh}; not gameplay acceptance"
            );
        }
        if let Some(permit) = permit {
            job.id = self.id()?;
            self.native_pipelines.submit_variant(
                permit,
                key,
                native_shader::pipeline::VariantJob::Graphics {
                    recipe: job,
                    options,
                },
            )?;
        }
        let captured = if capture_address.is_some() {
            Some((
                captured_vertex.ok_or(Error::Argument)?,
                captured_fragment.ok_or(Error::Argument)?,
            ))
        } else {
            None
        };
        Ok((id, draw_state, captured))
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
