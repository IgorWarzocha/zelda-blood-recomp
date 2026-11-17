//! A source-derived layout changes typing, never queued resource admission.
use super::*;

impl Plan {
    pub(super) fn generic_sampled_d2(
        &mut self,
        analysis: &n::Analysis,
        words: &[handles::Word],
        sampled_capacity: u32,
        sampled: Option<&SampledRecipe>,
    ) -> &'static str {
        if !matches!(
            analysis.program.stage,
            n::Stage::Vertex | n::Stage::Fragment
        ) || (sampled.is_none() && n::SingleSampledImage::from_uses(&analysis.images).is_err())
        {
            return "exact-source-ineligible";
        }
        if sampled_capacity < 4 {
            return "exact-capability";
        }
        let Some(&handles::Word::Known(handle)) = words.first() else {
            return "exact-queued-handle-unknown";
        };
        if words.len() != analysis.images.len()
            || words
                .iter()
                .any(|word| *word != handles::Word::Known(handle))
        {
            return "exact-queued-handle-unknown";
        }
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
        let groups = if let Some(sampled) = sampled {
            sampled.bindings.clone()
        } else {
            n::SingleSampledImage::from_uses(&analysis.images)
                .unwrap()
                .bindings(analysis.program.stage, &analysis.images)
        };
        let actual = &self.specializations[0];
        let Some(selected) = groups.iter().position(|group| {
            group.kind == actual.kind
                && group.shape == actual.shape
                && group.component == actual.component
                && group.depth == actual.depth
                && group.arrayed == actual.arrayed
                && group.multisampled == actual.multisampled
                && group.texel_swizzle == actual.texel_swizzle
        }) else {
            return "exact-live-type";
        };
        let entry = self.entries[0].pop().unwrap();
        self.entries = groups
            .iter()
            .map(|_| {
                vec![plan::Entry {
                    handle: u32::MAX,
                    attached: None,
                    access: 0,
                }]
            })
            .collect();
        self.entries[selected][0] = entry;
        self.specializations = groups;
        self.samplers = vec![n::SamplerBinding::runtime_map_policy(
            analysis.program.stage,
            1,
        )];
        "source-union-d2"
    }
}
