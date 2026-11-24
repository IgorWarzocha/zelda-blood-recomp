//! Join original CPU demand with retained admitted physical effects once.
//! Query reductions have already been placed in this exact physical sequence.
use super::*;
use crate::{PhysicalSlice, host_observation::Point};
use std::collections::BTreeMap;

impl Device {
    /// Scheduling permission only. The accepted physical sequence and current
    /// CPU publication still have to establish their own exact proofs.
    pub fn can_nominate_report_points(&self) -> bool {
        self.new_images.is_empty()
            && self.probe.generation.is_none()
            && !self.window_trace.active()
            && self.world_trace.is_none()
            && self.postprocess_lineage.is_none()
            && !self.preparation.0.fault.tracing()
            && !crate::argument_probe_enabled()
    }

    pub(super) fn prepare_host_points(
        &self,
        lists: &[Program],
        raw: &[PhysicalSlice],
        event_count: usize,
    ) -> Result<(u64, Vec<Arc<Point>>), Error> {
        let base_tail = self
            .submitted
            .checked_add(event_count as u64 + 1)
            .ok_or(Error::Invalid("timeline exhausted"))?;
        // Exact physical positions are carried across interior waits and
        // auxiliaries. Opaque effects never acquire an inferred observation.
        if !self.can_nominate_report_points() || raw.is_empty() || lists.is_empty() {
            decline(raw, "body");
            return Ok((base_tail, Vec::new()));
        }
        let mut encodings = Vec::with_capacity(lists.len());
        let mut has_report_cut = false;
        for program in lists {
            let encoding = program.0.encoding()?;
            if encoding.has_scene()
                || encoding.generated_use().is_some()
                || !encoding.seed_images.is_empty()
            {
                decline(raw, "encoding");
                return Ok((base_tail, Vec::new()));
            }
            has_report_cut |= !encoding.report_cuts.is_empty();
            encodings.push(encoding);
        }
        // The original workload observed early completion only at real
        // report cuts. Ordinary raw release keeps the original physical tail.
        if !has_report_cut {
            decline(raw, "no_report_cut");
            return Ok((base_tail, Vec::new()));
        }
        let effects = lists
            .iter()
            .map(Program::observation_effects)
            .collect::<Vec<_>>();
        if effects.iter().any(|effect| !effect.supported) {
            decline(raw, "effects");
            return Ok((base_tail, Vec::new()));
        }
        // Both ordinals refer to the retained actual physical sequence, after
        // leading counter reductions and before the final host-release companion.
        let mut groups = BTreeMap::<(usize, usize), Vec<PhysicalSlice>>::new();
        for slice in raw {
            let (start, end) = (slice.address(), slice.address() + slice.size());
            let Some(last_touch) = effects
                .iter()
                .rposition(|effect| effect.touches.overlaps(start, end))
            else {
                continue;
            };
            let encoding = &encodings[last_touch];
            let Some(cut) = encoding
                .report_cuts
                .iter()
                .find(|cut| cut.covers(slice) && cut.after_command < encoding.command_count())
            else {
                continue;
            };
            // The recorded cut proves complete final report writes and no
            // later touches inside its programme. Last touch extends that
            // proof over every later physical programme.
            groups
                .entry((last_touch + 1, cut.after_command))
                .or_default()
                .push(slice.clone());
        }
        let native_marker = self.host_points.supported;
        if groups.is_empty() {
            decline(raw, "coverage_or_last_touch");
            return Ok((base_tail, Vec::new()));
        }
        let value = base_tail
            .checked_add(if native_marker {
                0
            } else {
                groups.len() as u64
            })
            .ok_or(Error::Invalid("timeline exhausted"))?;
        let points = groups
            .into_iter()
            .map(|((after, command), spans)| {
                let suffix = encodings[after - 1..]
                    .iter()
                    .map(|encoding| encoding.command_count())
                    .sum::<usize>()
                    - command;
                let report_bytes = spans.iter().map(PhysicalSlice::size).sum();
                Point::prepare(
                    &self.timeline,
                    &self.preparation.0.fault,
                    value,
                    after,
                    command,
                    suffix,
                    report_bytes,
                    spans,
                    native_marker,
                )
            })
            .collect::<Result<Vec<_>, Error>>();
        match points {
            Ok(points) => Ok((value, points)),
            Err(Error::Vulkan(
                vk::Result::ERROR_OUT_OF_DEVICE_MEMORY | vk::Result::ERROR_OUT_OF_HOST_MEMORY,
            )) => {
                platform::frame_trace::event(
                    "nvn_host_point_decline",
                    format_args!("reason=point_allocation ranges={}", raw.len()),
                );
                Ok((base_tail, Vec::new()))
            }
            Err(error) => self.timeline.track(Err(error)),
        }
    }
}

fn decline(raw: &[PhysicalSlice], reason: &str) {
    if !raw.is_empty() {
        platform::frame_trace::event(
            "nvn_host_point_decline",
            format_args!("reason={reason} ranges={}", raw.len()),
        );
    }
}
