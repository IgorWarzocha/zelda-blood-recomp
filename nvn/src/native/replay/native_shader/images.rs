//! Select eligible typed image resources from exact handles or actual directories.
use super::*;
use crate::native::DeviceSession;
use crate::native::descriptor_slot::{ImageGeometry, Value};
use crate::record::{AttachedTexture, DescriptorPoolRef};

mod admission;
mod backing;
mod cache;
mod capacity;
pub(in crate::native::replay) use capacity::graphics_image_counts;
pub(in crate::native::replay) use capacity::sampled_capacities;
mod dependencies;
mod diagnostics;
mod directories;
mod directory_map;
mod executable;
mod generic;
pub(super) use generic::Shape as SampledShape;
mod handles;
mod inputs;
pub(super) use inputs::Proof as HandleInputs;
pub(super) use inputs::Read as HandleRead;
mod maps;
mod plan;
mod resources;
mod retained;
mod schedule;
pub(in crate::native::replay) use resources::declarations;
mod samplers;
mod trace;
mod types;
pub(in crate::native::replay) use cache::DeferredSources;
pub(in crate::native::replay) use cache::Plans;
pub(in crate::native::replay) use cache::StagePackets;
pub(super) use cache::Validation;
pub(super) use diagnostics::compile_failure_facts;
pub(super) use diagnostics::record_buffer_admission;
pub(super) use diagnostics::record_root_proofs;
pub(in crate::native::replay) use directories::Directories;
pub(super) use handles::Recipe as HandleRecipe;
pub(super) use handles::guest_constants;
pub(super) use handles::immutable_inputs;
pub(super) use handles::{MAX_HANDLES, Word as HandleSelection};
pub(super) use plan::Plan;
use types::{consumes_sampler, dimension};

enum Candidate {
    Word(u32),
    Registered(u32, AttachedTexture, ImageGeometry),
}

impl Executor {
    fn build_native_image_plan(
        &mut self,
        runtime: &DeviceSession,
        analysis: &n::Analysis,
        words: &[handles::Word],
    ) -> Result<(Plan, Vec<diagnostics::Admission>), Error> {
        let mut plan = Plan::default();
        let mut admissions = Vec::new();
        let profiling = diagnostics::enabled();
        if analysis.images.is_empty() {
            return Ok((plan, admissions));
        }
        let Some(pool) = self.active.images.texture_pool else {
            return Ok((plan, admissions));
        };
        let mut sampler_ids = std::collections::BTreeSet::new();
        let mut dynamic_sampler = false;
        let mut texture_directory = None;
        let mut repeated = admission::Repeated::default();
        let mut direct_handles = std::collections::HashMap::new();
        let mut mapped_textures = backing::Mapped::default();
        let mut null_sampler = false;
        for (usage, word) in analysis.images.iter().zip(words) {
            if let Some(receipt) = repeated.get(usage, word) {
                receipt.apply(&mut plan, usage.instruction);
                if profiling && admissions.len() < 256 {
                    admissions.push(receipt.diagnostic(usage.instruction, word));
                }
                continue;
            }
            let mut receipt = admission::Receipt::default();
            let mut admitted: std::collections::HashMap<
                u64,
                Vec<Option<crate::record::TextureView>>,
            > = Default::default();
            let dynamic = matches!(word, handles::Word::Opaque);
            let directory: &[(u32, Value)] = if dynamic {
                if texture_directory.is_none() {
                    texture_directory = Some(self.native_directories.resolve(
                        runtime,
                        pool,
                        &mut plan.dependencies,
                    )?);
                }
                texture_directory.as_ref().unwrap().as_slice()
            } else {
                &[]
            };
            let candidates = word.values().iter().copied().map(Candidate::Word).chain(
                directory.iter().filter_map(|&(id, value)| match value {
                    Value::Texture(attached, geometry) => {
                        Some(Candidate::Registered(id, attached, geometry))
                    }
                    _ => None,
                }),
            );
            for candidate in candidates {
                let (handle, attached, static_sampler) = match candidate {
                    Candidate::Word(word) => {
                        let id = word & 0xfffff;
                        if id >= pool.count {
                            continue;
                        }
                        let attached = if let Some(&attached) = direct_handles.get(&id) {
                            attached
                        } else {
                            let attached = match plan.dependencies.descriptor(runtime, pool, id)? {
                                Some(Value::Texture(attached, geometry)) => {
                                    Some((attached, geometry))
                                }
                                _ => None,
                            };
                            direct_handles.insert(id, attached);
                            attached
                        };
                        (id, attached, Some(word >> 20))
                    }
                    Candidate::Registered(id, attached, geometry) => {
                        (id, Some((attached, geometry)), None)
                    }
                };
                if handle >= pool.count {
                    continue;
                }
                let Some((attached, texture)) = attached else {
                    // Only an explicitly zero handle and genuinely empty TIC
                    // denote NVN's null texture; no missing nonzero substitute.
                    if handle != 0
                        || usage.kind != n::ImageKind::Sampled
                        || static_sampler != Some(0)
                    {
                        continue;
                    }
                    let key = runtime.descriptor_key(pool, 0)?;
                    if runtime.shared.descriptors.contains_key(&key)
                        || !plan.dependencies.null_empty(runtime, pool.addr.value())?
                        || !self.gpu.null_image_descriptor_supported()
                    {
                        continue;
                    }
                    let (shape, arrayed) = dimension(usage.dimension)?;
                    let candidate = n::ImageBinding {
                        binding: 0,
                        count: 0,
                        kind: usage.kind,
                        shape,
                        component: n::Scalar::Float,
                        arrayed,
                        multisampled: false,
                        depth: false,
                        format: 0,
                        access: usage.access,
                        instructions: Vec::new(),
                        texel_swizzle: [2, 3, 4, 5],
                    };
                    if !usage.accepts_binding(&candidate) {
                        continue;
                    }
                    receipt.admit(plan.add(
                        analysis.program.stage,
                        candidate,
                        handle,
                        None,
                        usage.instruction,
                        false,
                    )?);
                    if consumes_sampler(usage.opcode) {
                        null_sampler = true;
                        if let Some(id) = static_sampler {
                            sampler_ids.insert(id);
                        }
                        dynamic_sampler |= dynamic;
                    }
                    continue;
                };
                let Some(candidate) = types::candidate(usage, &texture, attached)? else {
                    continue;
                };
                if !usage.accepts_binding(&candidate) {
                    continue;
                }
                if !mapped_textures.available(
                    runtime,
                    attached.serial.value(),
                    &texture,
                    &mut plan.dependencies,
                )? {
                    continue;
                }
                if profiling {
                    let views = admitted.entry(attached.serial.value()).or_default();
                    if !views.contains(&attached.view) {
                        views.push(attached.view);
                    }
                }
                if usage.kind == n::ImageKind::Sampled
                    && candidate.shape != n::ImageShape::Buffer
                    && consumes_sampler(usage.opcode)
                {
                    if let Some(id) = static_sampler {
                        sampler_ids.insert(id);
                    }
                    dynamic_sampler |= dynamic;
                }
                receipt.admit(plan.add(
                    analysis.program.stage,
                    candidate,
                    handle,
                    Some(attached),
                    usage.instruction,
                    dynamic,
                )?);
            }
            receipt.views = admitted.values().map(Vec::len).sum();
            receipt.serials = admitted.len();
            if profiling && admissions.len() < 256 {
                admissions.push(receipt.diagnostic(usage.instruction, word));
            }
            repeated.finish(usage, word, receipt);
        }
        self.native_sampler_plan(
            runtime,
            analysis.program.stage,
            &mut plan,
            sampler_ids,
            dynamic_sampler,
            null_sampler,
        )?;
        Ok((plan, admissions))
    }
}
