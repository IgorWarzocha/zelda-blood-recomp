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
        let mut ordinary = lists.len() >= 2;
        let mut reports = true;
        for program in lists {
            let encoding = program.0.encoding()?;
            let effect = program.observation_effects();
            if encoding.has_scene()
                || encoding.generated_use().is_some()
                || !encoding.seed_images.is_empty()
            {
                decline(raw, "encoding");
                return Ok((base_tail, Vec::new()));
            }
            // Semantic report/query reductions are already part of the
            // complete physical Program. Their retained exact effects permit
            // a whole-program cut even in a mixed ordinary/report batch.
            ordinary &= effect.supported || effect.reports_supported;
            reports &= effect.reports_supported;
        }
        if !ordinary && !reports {
            decline(raw, "effects");
            return Ok((base_tail, Vec::new()));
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
        // Both ordinals refer to the retained actual physical sequence, after
        // leading counter reductions and before the final host-release companion.
        let mut groups = BTreeMap::<(usize, usize), (bool, Vec<PhysicalSlice>)>::new();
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
            let encoding = lists[writer].0.encoding()?;
            let report = encoding
                .report_cuts
                .iter()
                .find(|cut| reports && cut.covers(slice));
            let (command, report) = if let Some(cut) = report {
                // A report cut already proves all later operands within this
                // encoding. It must still leave genuine original commands after it.
                if cut.after_command >= encoding.command_count() {
                    continue;
                }
                (cut.after_command, true)
            } else if ordinary && after < lists.len() {
                (encoding.command_count(), false)
            } else {
                continue;
            };
            groups
                .entry((after, command))
                .or_insert_with(|| (report, Vec::new()))
                .1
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
            .map(|((after, command), (report, spans))| {
                let suffix = lists[after - 1..]
                    .iter()
                    .map(|program| {
                        program
                            .0
                            .encoding()
                            .map(|encoding| encoding.command_count())
                    })
                    .try_fold(0usize, |sum, count| Ok::<_, Error>(sum + count?))?
                    - command;
                let report_bytes = if report {
                    spans.iter().map(PhysicalSlice::size).sum()
                } else {
                    0
                };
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
