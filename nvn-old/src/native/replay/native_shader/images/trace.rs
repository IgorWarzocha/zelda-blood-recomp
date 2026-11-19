//! Reuse already-resolved plan words; graph observation adds no guest reads.
use super::*;
use std::fmt::Write;

const LIMIT: usize = 64;

impl Plans {
    pub(in crate::native::replay::native_shader) fn scene_receipt(
        &self,
        plan: &Arc<Plan>,
        source: &n::Source,
        analysis: &n::Analysis,
    ) -> String {
        let mut receipt = String::new();
        let _ = write!(
            receipt,
            "original_identity={:?};",
            source.original_identity()
        );
        let key = self.scene_key(plan, source.identity());
        let words = key.map(|key| key.words());
        for (index, usage) in analysis.images.iter().take(LIMIT).enumerate() {
            let _ = write!(
                receipt,
                " use={usage:?}/queued_word={:?}/base_zero={:?};",
                words.and_then(|words| words.get(index)),
                source.normalized_base_sample(usage)
            );
        }
        for spec in plan.specializations().iter().take(LIMIT) {
            let _ = write!(
                receipt,
                " group=({},kind={:?},shape={:?},format={},count={},access={},instructions={:?},omitted_instructions={});",
                spec.binding,
                spec.kind,
                spec.shape,
                spec.format,
                spec.count,
                spec.access,
                &spec.instructions[..spec.instructions.len().min(LIMIT)],
                spec.instructions.len().saturating_sub(LIMIT)
            );
        }
        let _ = write!(
            receipt,
            " map={:?}; sampler_entries={:?}; omitted_uses={} omitted_groups={} omitted_map={} omitted_samplers={}; queued_words_cached={}; directory_entries_are_bound_alternatives_not_executed_selection",
            &plan.image_map()[..plan.image_map().len().min(LIMIT)],
            &plan.sampler_entries()[..plan.sampler_entries().len().min(LIMIT)],
            analysis.images.len().saturating_sub(LIMIT),
            plan.specializations().len().saturating_sub(LIMIT),
            plan.image_map().len().saturating_sub(LIMIT),
            plan.sampler_entries().len().saturating_sub(LIMIT),
            key.is_some()
        );
        receipt
    }
}

// Capture consumes the same immutable entries used by native_image_resources;
// later cache contents or descriptor registrations cannot replace this owner.
impl Prepared {
    pub(in crate::native::replay) fn diagnostic_image_handle(
        &self,
        binding: u32,
        element: u32,
    ) -> Option<u32> {
        let plan = self.diagnostic_image_plan.as_ref()?;
        let group = plan
            .specializations()
            .iter()
            .position(|spec| spec.binding == binding)?;
        let entry = plan.image_entries(group).get(element as usize)?;
        // Zero can be a real admitted null handle. MAX is capacity padding.
        (entry.handle != u32::MAX).then_some(entry.handle)
    }
}
