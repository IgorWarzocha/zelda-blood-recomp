//! Join original CPU demand with retained admitted physical effects once,
//! then carry the last producer positions through queue acceptance.
use super::*;
use crate::{PhysicalSlice, host_observation::Point};
use std::collections::BTreeMap;

impl Device {
    pub(super) fn prepare_host_points(
        &self,
        lists: &[Program],
        raw: &[PhysicalSlice],
        interior: &[(usize, Submission)],
    ) -> Result<Vec<Arc<Point>>, Error> {
        // Capability and eligibility are separate. This first class preserves
        // one existing VkSubmitInfo2: no interior waits, seed acquisitions,
        // deferred query reductions, generated chains or diagnostic companions.
        if !self.host_points.supported
            || raw.is_empty()
            || lists.len() < 2
            || !interior.is_empty()
            || !self.new_images.is_empty()
            || self.probe.generation.is_some()
            || self.window_trace.active()
            || self.world_trace.is_some()
            || self.postprocess_lineage.is_some()
            || self.preparation.0.fault.tracing()
            || crate::argument_probe_enabled()
        {
            return Ok(Vec::new());
        }
        // The caller validated each retained raw-host mapping. Block::mapped
        // admits only HOST_VISIBLE | HOST_COHERENT storage and rejects imports.
        for program in lists {
            let encoding = program.0.encoding()?;
            if encoding.has_timestamps()
                || encoding.has_scene()
                || encoding.generated_use().is_some()
                || !encoding.seed_images.is_empty()
                || !program.observation_effects().supported
            {
                return Ok(Vec::new());
            }
        }
        let effects = lists
            .iter()
            .map(Program::observation_effects)
            .collect::<Vec<_>>();
        let mut written = crate::hazards::Ranges::default();
        for effect in &effects {
            for range in effect.writes.ranges() {
                written.insert(range.start, range.end);
            }
        }
        let mut groups = BTreeMap::<usize, Vec<PhysicalSlice>>::new();
        for slice in raw {
            let (start, end) = (slice.address(), slice.address() + slice.size());
            let mut gap = false;
            written.gaps(start, end, |_, _| gap = true);
            if gap {
                continue;
            }
            let writer = effects
                .iter()
                .rposition(|effect| effect.writes.overlaps(start, end));
            let touched = effects
                .iter()
                .rposition(|effect| effect.touches.overlaps(start, end));
            let Some(writer) = writer.filter(|writer| Some(*writer) == touched) else {
                continue;
            };
            let after = writer + 1;
            if after < lists.len() {
                groups.entry(after).or_default().push(slice.clone());
            }
        }
        let value = self
            .submitted
            .checked_add(1)
            .ok_or(Error::Invalid("timeline exhausted"))?;
        groups
            .into_iter()
            .map(|(after, spans)| {
                Point::prepare(
                    &self.timeline,
                    &self.preparation.0.fault,
                    value,
                    after,
                    spans,
                )
            })
            .collect()
    }
}
