//! Separate the source's immutable ABI from one live sampled TIC/TSC pair.
use super::*;
use crate::native::DeviceSession;

pub(in crate::native::replay::native_shader) struct Shape {
    pub(super) images: [n::ImageBinding; 4],
    pub(super) sampler: n::SamplerBinding,
    declarations: Arc<[g::DescriptorBinding]>,
    access: [u32; 4],
    samples: [bool; 4],
}

pub(super) struct Sampled {
    pub(super) shape: Arc<Shape>,
    pub(super) group: usize,
    pub(super) entry: plan::Entry,
    pub(super) sampler: (u32, Option<[u8; 44]>),
    pub(super) map: [n::ImageMapEntry; 5],
}

impl Shape {
    pub(in crate::native::replay::native_shader) fn new(analysis: &n::Analysis) -> Option<Self> {
        let stage = analysis.program.stage;
        if !matches!(stage, n::Stage::Vertex | n::Stage::Fragment) {
            return None;
        }
        let recipe = n::SingleSampledImage::from_uses(&analysis.images).ok()?;
        let images: [n::ImageBinding; 4] =
            recipe.bindings(stage, &analysis.images).try_into().ok()?;
        let sampler = n::SamplerBinding::runtime_map_policy(stage, 1);
        let mut access = [0; 4];
        let mut samples = [false; 4];
        for (group, binding) in images.iter().enumerate() {
            for usage in &analysis.images {
                if usage.accepts_binding(binding) {
                    access[group] |= usage.access;
                    samples[group] |= consumes_sampler(usage.opcode);
                }
            }
        }
        let declarations =
            resources::declarations(stage, &images, std::slice::from_ref(&sampler), false).into();
        Some(Self {
            images,
            sampler,
            declarations,
            access,
            samples,
        })
    }

    fn group(&self, actual: &n::ImageBinding) -> Option<usize> {
        self.images.iter().position(|group| {
            group.kind == actual.kind
                && group.shape == actual.shape
                && group.component == actual.component
                && group.depth == actual.depth
                && group.arrayed == actual.arrayed
                && group.multisampled == actual.multisampled
                && group.texel_swizzle == actual.texel_swizzle
        })
    }
}

fn common_handle(analysis: &n::Analysis, words: &[handles::Word]) -> Option<u32> {
    let Some(&handles::Word::Known(handle)) = words.first() else {
        return None;
    };
    (words.len() == analysis.images.len()
        && words
            .iter()
            .all(|word| *word == handles::Word::Known(handle)))
    .then_some(handle)
}

impl Plan {
    fn install_sampled(
        &mut self,
        shape: Arc<Shape>,
        group: usize,
        entry: plan::Entry,
        sampler: (u32, [u8; 44]),
    ) {
        let map = std::array::from_fn(|index| {
            if index == shape.images.len() {
                return n::ImageMapEntry {
                    guest_handle: sampler.0,
                    binding: shape.sampler.binding,
                    element: 0,
                    sampler_policy: n::SamplerBinding::encode_policy([
                        sampler.1[2],
                        sampler.1[3],
                        sampler.1[4],
                    ]),
                };
            }
            let live = index == group;
            n::ImageMapEntry {
                guest_handle: if live { entry.handle } else { u32::MAX },
                binding: shape.images[index].binding,
                element: if live { 0 } else { u32::MAX },
                sampler_policy: 0,
            }
        });
        self.schedule = schedule::Schedule::single(
            entry.attached.expect("live sampled texture").serial.value(),
            group,
        );
        self.declarations = shape.declarations.clone();
        self.sampled = Some(Sampled {
            shape,
            group,
            entry,
            sampler: (sampler.0, Some(sampler.1)),
            map,
        });
    }

    // Exact construction still publishes the same ABI if its complete
    // result qualifies, including when the compact observation raced.
    pub(super) fn generic_sampled_d2(
        &mut self,
        shape: Option<&Arc<Shape>>,
        analysis: &n::Analysis,
        words: &[handles::Word],
        sampled_capacity: u32,
    ) -> &'static str {
        let Some(shape) = shape else {
            return "exact-source-ineligible";
        };
        if sampled_capacity < 4 {
            return "exact-capability";
        }
        let Some(handle) = common_handle(analysis, words) else {
            return "exact-queued-handle-unknown";
        };
        if self.specializations.len() != 1
            || self.entries.len() != 1
            || self.entries[0].len() != 1
            || self.entries[0][0].attached.is_none()
            || self.entries[0][0].handle != handle & 0xfffff
            || self.sampler_entries.len() != 1
            || self.sampler_entries[0].0 != handle >> 20
        {
            return "exact-live-membership";
        }
        let Some(parameters) = self.sampler_entries[0].1 else {
            return "exact-live-sampler";
        };
        if parameters[2..5].iter().any(|&mode| mode > 7) {
            return "exact-sampler-mode";
        }
        let Some(group) = shape.group(&self.specializations[0]) else {
            return "exact-live-type";
        };
        let entry = self.entries[0].pop().unwrap();
        self.install_sampled(shape.clone(), group, entry, (handle >> 20, parameters));
        self.discard_construction();
        "source-union-d2"
    }
}

impl Executor {
    pub(super) fn admit_sampled_shape(
        &self,
        runtime: &DeviceSession,
        shape: &Arc<Shape>,
        analysis: &n::Analysis,
        words: &[handles::Word],
    ) -> Result<Option<(Plan, Vec<diagnostics::Admission>)>, Error> {
        let Some(handle) = common_handle(analysis, words) else {
            return Ok(None);
        };
        let (id, sampler) = (handle & 0xfffff, handle >> 20);
        let (Some(tics), Some(tscs)) = (
            self.active.images.texture_pool,
            self.active.images.sampler_pool,
        ) else {
            return Ok(None);
        };
        if id >= tics.count || sampler >= tscs.count {
            return Ok(None);
        }
        let mut plan = Plan::default();
        let Some(Value::Texture(attached)) = plan.dependencies.descriptor(runtime, tics, id)?
        else {
            return Ok(None);
        };
        let serial = attached.serial.value();
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        // Every certified operation is non-array sampled D2. Comparison
        // eligibility/access differ by the selected group, not guest handle.
        let Some(actual) = types::candidate(&analysis.images[0], &texture, attached)? else {
            return Ok(None);
        };
        let Some(group) = shape.group(&actual) else {
            return Ok(None);
        };
        if !shape.samples[group] {
            return Ok(None);
        }
        if !backing::available(runtime, &texture, &mut plan.dependencies)? {
            return Ok(None);
        }
        let Some(Value::Sampler(parameters)) =
            plan.dependencies.descriptor(runtime, tscs, sampler)?
        else {
            return Ok(None);
        };
        if parameters[2..5].iter().any(|&mode| mode > 7) {
            return Ok(None);
        }
        let admissions = if diagnostics::enabled() {
            analysis
                .images
                .iter()
                .take(256)
                .map(|usage| {
                    let admitted = usize::from(usage.accepts_binding(&actual));
                    diagnostics::Admission {
                        instruction: usage.instruction,
                        class: "known",
                        views: admitted,
                        serials: admitted,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        plan.install_sampled(
            shape.clone(),
            group,
            plan::Entry {
                handle: id,
                attached: Some(attached),
                access: shape.access[group],
                origins: 1,
            },
            (sampler, parameters),
        );
        plan.abi = "source-union-d2";
        Ok(Some((plan, admissions)))
    }
}
