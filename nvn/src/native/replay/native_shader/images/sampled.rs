//! Source-owned sampled layout; every construction still resolves live membership.
use super::*;
use std::collections::{BTreeSet, HashSet};

pub(in crate::native::replay::native_shader) struct Recipe {
    stage: n::Stage,
    image_count: usize,
    pub(super) bindings: Vec<n::ImageBinding>,
    instructions: [Vec<u32>; 2],
}

impl Recipe {
    pub(in crate::native::replay::native_shader) fn new(analysis: &n::Analysis) -> Option<Self> {
        if !matches!(
            analysis.program.stage,
            n::Stage::Vertex | n::Stage::Fragment
        ) || analysis
            .images
            .iter()
            .any(|usage| usage.access != n::ACCESS_READ)
        {
            return None;
        }
        let recipe = n::SingleSampledImage::from_uses(&analysis.images).ok()?;
        let bindings = recipe.bindings(analysis.program.stage, &analysis.images);
        let mut instructions: [Vec<u32>; 2] = Default::default();
        for (class, instructions) in instructions.iter_mut().enumerate() {
            let prototype = bindings.iter().find(|binding| {
                binding.component == n::Scalar::Float && binding.depth == (class != 0)
            })?;
            // Plan::add keeps a first-use-ordered union. The compiler's generic
            // ABI retains its original binding lists, including their ordering.
            let mut seen = HashSet::new();
            *instructions = prototype
                .instructions
                .iter()
                .copied()
                .filter(|instruction| seen.insert(*instruction))
                .collect();
        }
        Some(Self {
            stage: analysis.program.stage,
            image_count: analysis.images.len(),
            bindings,
            instructions,
        })
    }

    pub(super) fn build(
        &self,
        executor: &mut Executor,
        runtime: &Runtime,
        analysis: &n::Analysis,
        words: &[handles::Word],
        pool: DescriptorPoolRef,
        profiling: bool,
    ) -> Result<Option<(Plan, Vec<diagnostics::Admission>)>, Error> {
        let Some(&handles::Word::Known(handle)) = words.first() else {
            return Ok(None);
        };
        if self.stage != analysis.program.stage
            || self.image_count != analysis.images.len()
            || words.len() != self.image_count
            || words.iter().any(|word| *word != handles::Word::Known(handle))
            // Null admission observes raw TIC bytes and stays on its ordinary path.
            || handle & 0xfffff == 0
        {
            return Ok(None);
        }
        let mut plan = Plan::default();
        let live = self.live_binding(runtime, analysis, pool, handle, &mut plan.dependencies)?;
        let admissions = if profiling {
            analysis
                .images
                .iter()
                .take(256)
                .map(|usage| {
                    let admitted = live
                        .as_ref()
                        .is_some_and(|(candidate, _)| usage.accepts_binding(candidate));
                    diagnostics::Admission {
                        instruction: usage.instruction,
                        class: "known",
                        views: usize::from(admitted),
                        serials: usize::from(admitted),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        if let Some((candidate, attached)) = live {
            let instructions = &self.instructions[usize::from(candidate.depth)];
            plan.install_single_sampled(
                self.stage,
                candidate,
                handle & 0xfffff,
                attached,
                instructions,
            );
            executor.native_sampler_plan(
                runtime,
                self.stage,
                &mut plan,
                BTreeSet::from([handle >> 20]),
                false,
                false,
            )?;
        }
        Ok(Some((plan, admissions)))
    }

    fn live_binding(
        &self,
        runtime: &Runtime,
        analysis: &n::Analysis,
        pool: DescriptorPoolRef,
        handle: u32,
        dependencies: &mut dependencies::Dependencies,
    ) -> Result<Option<(n::ImageBinding, AttachedTexture)>, Error> {
        let id = handle & 0xfffff;
        if id >= pool.count {
            return Ok(None);
        }
        let Some(Value::Texture(attached)) = dependencies.descriptor(runtime, pool, id)? else {
            return Ok(None);
        };
        let texture = runtime
            .textures
            .get(&attached.serial.value())
            .ok_or(Error::Object(attached.serial.value()))?;
        let Some(candidate) = types::candidate(&analysis.images[0], &texture, attached)? else {
            return Ok(None);
        };
        // The source recipe proves constant-operand, read-only D2 sampled uses.
        // For this current D2/non-array candidate, the shared compiler predicate
        // varies only with multisampling and depth. Retained instruction unions
        // were built by that same predicate, never from a prior live texture.
        if candidate.kind != n::ImageKind::Sampled
            || candidate.shape != n::ImageShape::D2
            || candidate.arrayed
            || candidate.multisampled
            || self.instructions[usize::from(candidate.depth)].is_empty()
        {
            return Ok(None);
        }
        if !backing::Mapped::default().available(
            runtime,
            attached.serial.value(),
            &texture,
            dependencies,
        )? {
            return Ok(None);
        }
        Ok(Some((candidate, attached)))
    }
}
