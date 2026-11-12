//! Select eligible typed image resources from exact handles or actual directories.
use super::*;
use crate::native::descriptor_slot::Value;
use crate::record::{AttachedTexture, DescriptorPoolRef};

mod backing;
mod diagnostics;
mod directories;
mod handles;
mod plan;
mod resources;
mod samplers;
mod types;
pub(super) use diagnostics::compile_failure_facts;
pub(in crate::native::replay) use directories::Directories;
use plan::Plan;
use types::{consumes_sampler, dimension};

impl Executor {
    pub(super) fn native_image_plan(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        analysis: &n::Analysis,
    ) -> Result<Plan, Error> {
        let mut plan = Plan::default();
        if analysis.images.is_empty() {
            return Ok(plan);
        }
        let Some(pool) = self.images.texture_pool else {
            return Ok(plan);
        };
        let mut sampler_ids = std::collections::BTreeSet::new();
        let mut dynamic_sampler = false;
        let mut texture_directory = None;
        let mut mapped_textures = backing::Mapped::default();
        let mut null_sampler = false;
        for usage in &analysis.images {
            let mut static_sampler = None;
            let mut dynamic = false;
            let word =
                self.native_image_handle_word(runtime, source, analysis.program, usage.handle)?;
            let handles: Vec<u32> = match word {
                handles::Word::Known(handle) => {
                    static_sampler = Some(handle >> 20);
                    vec![handle & 0xfffff]
                }
                handles::Word::Unavailable => Vec::new(),
                handles::Word::Opaque => {
                    dynamic = true;
                    if texture_directory.is_none() {
                        texture_directory = Some(self.native_directories.resolve(runtime, pool)?);
                    }
                    texture_directory
                        .as_ref()
                        .unwrap()
                        .iter()
                        .filter_map(|&(id, value)| matches!(value, Value::Texture(_)).then_some(id))
                        .collect()
                }
            };
            for handle in handles {
                if handle >= pool.count {
                    continue;
                }
                let attached = runtime.texture_descriptor(pool, handle)?;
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
                        || runtime
                            .gpu_read(pool.addr.value(), 32)?
                            .iter()
                            .any(|&b| b != 0)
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
                        instructions: vec![usage.instruction],
                        texel_swizzle: [2, 3, 4, 5],
                    };
                    if !usage.accepts_binding(&candidate) {
                        continue;
                    }
                    plan.add(analysis.program.stage, candidate, handle, None)?;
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
                let Some(mut candidate) = types::candidate(usage, &texture, attached)? else {
                    continue;
                };
                if !usage.accepts_binding(&candidate)
                    || !mapped_textures.available(runtime, attached.serial.value(), &texture)?
                {
                    continue;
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
                candidate.instructions.push(usage.instruction);
                plan.add(analysis.program.stage, candidate, handle, Some(attached))?;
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
        // Admission knows every candidate before residency begins. Protect the
        // whole stage plan now: incrementally protecting resolved views lets
        // the LRU evict candidates this same operation has not reached yet.
        let mut protected: std::collections::HashSet<_> =
            self.operation_textures.iter().copied().collect();
        for (_, attached) in plan.entries.iter().flatten() {
            if let Some(attached) = attached {
                let serial = attached.serial.value();
                if protected.insert(serial) {
                    self.operation_textures.push(serial);
                }
            }
        }
        Ok(plan)
    }
}
