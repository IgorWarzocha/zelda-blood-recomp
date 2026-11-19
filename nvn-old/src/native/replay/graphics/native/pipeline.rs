//! Exact native source specialisations share the real fixed-function recipe.
use super::*;
use crate::native::DeviceSession;
use std::borrow::Cow;
#[path = "capture_spirv.rs"]
mod capture_spirv;
#[path = "fragment_capture.rs"]
mod fragment_capture;
#[path = "output_capture.rs"]
mod output_capture;

type CapturedModules = (Arc<[u32]>, Arc<[u32]>);

pub(super) struct ProductWords(pub(super) Arc<native_shader::metadata::Product>);

impl g::ShaderWordSource for ProductWords {
    fn words(&self) -> &[u32] {
        &self.0.artifact.spirv
    }
}

pub(super) fn glyph_capture_selected<'a>(
    stages: impl ExactSizeIterator<Item = &'a Arc<native_shader::metadata::Product>>,
) -> bool {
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
    if stages.len() != 2 {
        return false;
    }
    let (vertex, fragment) = stages.fold((false, false), |(vertex, fragment), stage| {
        (
            vertex || stage.artifact.stage == n::Stage::Vertex && stage.identity == VERTEX,
            fragment || stage.artifact.stage == n::Stage::Fragment && stage.identity == FRAGMENT,
        )
    });
    vertex && fragment
}

impl Executor {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn native_graphics_pipeline(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        primitive: i32,
        plan: &preflight::Plan,
        state_specialization: Option<Arc<[vk::NativeStageSpecialization]>>,
        formats: &[v::Format],
        depth: v::Format,
        stencil: v::Format,
        bindings: &[v::VertexInputBindingDescription],
        attributes: &[v::VertexInputAttributeDescription],
        shading: g::ShadingRateState,
        mesh: bool,
        capture_address: Option<u64>,
    ) -> Result<(u64, Option<g::NativeGraphicsState>, Option<CapturedModules>), Error> {
        let recipe = &plan.recipe;
        let stages = &recipe.products;
        if capture_address.is_some() && (mesh || !glyph_capture_selected(stages.iter())) {
            return Err(Error::FrameDump(
                "shader output capture requires the exact glyph vertex/fragment pair".into(),
            ));
        }
        let draw_state = plan.fixed_state;
        let flags = recipe.flags;
        let mut options = plan.options.clone();
        let base = &plan.key;
        let live_state = state_specialization.is_some();
        if let Some(state_specialization) = state_specialization {
            options.specialization = self
                .programs
                .pipelines
                .specialize(base, state_specialization)?;
        }
        let key = if options.specialization.is_empty() {
            Cow::Borrowed(base)
        } else {
            Cow::Owned(
                base.clone()
                    .with_specialization(options.specialization.clone()),
            )
        };
        let mut generic = None;
        if capture_address.is_none() {
            if plan.ready.is_none() {
                self.programs
                    .pipelines
                    .poll_required(&mut self.gpu, &mut self.native_pipeline_counts)?;
            }
            if live_state {
                self.programs.pipelines.poll_variants(&mut self.gpu)?;
            }
            if options.specialization.is_empty() {
                if let Some(id) = plan.ready {
                    return Ok((id, draw_state, None));
                }
            }
            if let Some(&id) = self.programs.pipelines.get(&key) {
                return Ok((id, draw_state, None));
            }
            generic = plan
                .ready
                .or_else(|| self.programs.pipelines.get(base).copied());
            if let Some(id) = generic {
                if !self.programs.pipelines.wants_variant(&key) {
                    return Ok((id, draw_state, None));
                }
            }
        }
        // Reserve real scheduler capacity before retaining any stage products.
        // A permit is released automatically if recipe construction fails.
        let required = if capture_address.is_none() && generic.is_none() {
            Some(
                self.programs
                    .pipelines
                    .reserve_required(&mut self.gpu, base)?,
            )
        } else {
            None
        };
        let permit = if capture_address.is_none() && generic.is_some() {
            self.programs
                .pipelines
                .reserve_variant(&mut self.gpu, &key)?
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
                    _ => g::ShaderWords::retain(ProductWords(stage.clone())),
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
            &recipe.masks,
            shading,
        )?;
        if let Some(permit) = required {
            let mut probe_options = options.clone();
            probe_options.specialization = Arc::from([]);
            probe_options.cache_only = true;
            match job.with_spec(|spec| self.gpu.install_native_graphics(id, spec, probe_options)) {
                Ok(()) => {
                    drop(permit);
                    self.programs.pipelines.insert(base.clone(), id);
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
            let signal =
                self.programs
                    .pipelines
                    .submit_required(permit, base.clone(), job, options)?;
            return Err(Error::NativeCompilationPending(signal));
        }
        if generic.is_none() {
            let samples = options.rasterization_samples;
            let dynamic = draw_state.is_some();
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
            self.programs.pipelines.submit_variant(
                permit,
                key.into_owned(),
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

pub(super) fn final_selector<'a>(
    stages: impl Iterator<Item = &'a Arc<native_shader::metadata::Product>>,
) -> shading_rate::Selector {
    stages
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

pub(super) fn mesh_primitive<'a>(
    mut stages: impl Iterator<Item = &'a Arc<native_shader::metadata::Product>>,
) -> Result<i32, Error> {
    let stage = stages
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
