//! Select eligible typed image resources from exact handles or actual directories.
use super::*;
use crate::native::descriptor_slot::Value;
use crate::record::{AttachedTexture, DescriptorPoolRef};

mod backing;
mod cache;
mod capacity;
pub(in crate::native::replay) use capacity::graphics_image_counts;
pub(in crate::native::replay) use capacity::sampled_capacities;
mod dependencies;
mod diagnostics;
mod directories;
mod directory_map;
mod generic;
mod handles;
mod inputs;
pub(super) use inputs::Proof as HandleInputs;
mod maps;
mod plan;
mod resources;
mod schedule;
pub(in crate::native::replay) use resources::declarations;
mod sampled;
mod samplers;
pub(super) use sampled::Recipe as SampledRecipe;
mod trace;
mod types;
pub(in crate::native::replay) use cache::Plans;
pub(super) use cache::Validation;
pub(super) use diagnostics::compile_failure_facts;
pub(super) use diagnostics::record_buffer_admission;
pub(super) use diagnostics::record_root_proofs;
pub(in crate::native::replay) use directories::Directories;
pub(super) use handles::Recipe as HandleRecipe;
pub(super) use handles::immutable_inputs;
pub(super) use plan::Plan;
use types::{consumes_sampler, dimension};

impl Executor {
    fn build_native_image_plan(
        &mut self,
        runtime: &Runtime,
        analysis: &n::Analysis,
        words: &[handles::Word],
        sampled: Option<&SampledRecipe>,
    ) -> Result<(Plan, Vec<diagnostics::Admission>), Error> {
        let profiling = diagnostics::enabled();
        if analysis.images.is_empty() {
            return Ok((Plan::default(), Vec::new()));
        }
        let Some(pool) = self.images.texture_pool else {
            return Ok((Plan::default(), Vec::new()));
        };
        if let Some(sampled) = sampled
            && let Some(result) = sampled.build(self, runtime, analysis, words, pool, profiling)?
        {
            self.native_image_plans.single_sampled_constructions += 1;
            return Ok(result);
        }
        let mut plan = Plan::default();
        let mut admissions = Vec::new();
        let mut sampler_ids = std::collections::BTreeSet::new();
        let mut dynamic_sampler = false;
        let mut texture_directory = None;
        let mut direct_handles = std::collections::HashMap::new();
        let mut mapped_textures = backing::Mapped::default();
        let mut null_sampler = false;
        for (usage, &word) in analysis.images.iter().zip(words) {
            let mut admitted: std::collections::HashMap<
                u64,
                Vec<Option<crate::record::TextureView>>,
            > = Default::default();
            let mut static_sampler = None;
            let mut dynamic = false;
            let (single, directory): (_, &[(u32, Value)]) = match word {
                handles::Word::Known(handle) => {
                    static_sampler = Some(handle >> 20);
                    let id = handle & 0xfffff;
                    if id >= pool.count {
                        (None, &[])
                    } else {
                        let attached = if let Some(&attached) = direct_handles.get(&id) {
                            attached
                        } else {
                            let attached = match plan.dependencies.descriptor(runtime, pool, id)? {
                                Some(Value::Texture(attached)) => Some(attached),
                                _ => None,
                            };
                            direct_handles.insert(id, attached);
                            attached
                        };
                        (Some((id, attached)), &[])
                    }
                }
                handles::Word::Unavailable => (None, &[]),
                handles::Word::Opaque => {
                    dynamic = true;
                    if texture_directory.is_none() {
                        texture_directory = Some(self.native_directories.resolve(
                            runtime,
                            pool,
                            &mut plan.dependencies,
                        )?);
                    }
                    (None, texture_directory.as_ref().unwrap().as_slice())
                }
            };
            // This build already owns the immutable directory. Borrow its
            // entries in the same order instead of copying it for every use.
            let handles = single
                .into_iter()
                .chain(directory.iter().filter_map(|&(id, value)| match value {
                    Value::Texture(attached) => Some((id, Some(attached))),
                    _ => None,
                }));
            for (handle, attached) in handles {
                if handle >= pool.count {
                    continue;
                }
                let Some(attached) = attached else {
                    // Only an explicitly zero handle and genuinely empty TIC
                    // denote NVN's null texture; no missing nonzero substitute.
                    if handle != 0
                        || usage.kind != n::ImageKind::Sampled
                        || static_sampler != Some(0)
                    {
                        continue;
                    }
                    let key = runtime.descriptor_key(pool, 0)?;
                    if runtime.descriptors.contains_key(&key)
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
                    plan.add(
                        analysis.program.stage,
                        candidate,
                        handle,
                        None,
                        usage.instruction,
                    )?;
                    if consumes_sampler(usage.opcode) {
                        null_sampler = true;
                        if let Some(id) = static_sampler {
                            sampler_ids.insert(id);
                        }
                        dynamic_sampler |= dynamic;
                    }
                    continue;
                };
                let texture = runtime
                    .textures
                    .get(&attached.serial.value())
                    .ok_or(Error::Object(attached.serial.value()))?;
                let Some(candidate) = types::candidate(usage, &texture, attached)? else {
                    continue;
                };
                if !usage.accepts_binding(&candidate)
                    || !mapped_textures.available(
                        runtime,
                        attached.serial.value(),
                        &texture,
                        &mut plan.dependencies,
                    )?
                {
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
                plan.add(
                    analysis.program.stage,
                    candidate,
                    handle,
                    Some(attached),
                    usage.instruction,
                )?;
            }
            if profiling && admissions.len() < 256 {
                admissions.push(diagnostics::Admission {
                    instruction: usage.instruction,
                    class: match word {
                        handles::Word::Known(_) => "known",
                        handles::Word::Opaque => "opaque",
                        handles::Word::Unavailable => "unavailable",
                    },
                    views: admitted.values().map(Vec::len).sum(),
                    serials: admitted.len(),
                });
            }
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
