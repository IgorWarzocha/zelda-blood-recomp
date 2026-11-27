//! Join original CPU demand with retained admitted physical effects once.
//! Query reductions have already been placed in this exact physical sequence.
use super::*;
use crate::{
    PhysicalSlice,
    hazards::Ranges,
    host_observation::Point,
    program::{Encoding, ObservationEffects, PointSupport},
};
use std::collections::BTreeMap;

mod audit;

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
        let mut encoding_declined = false;
        for program in lists {
            let encoding = match program.0.encoding() {
                Ok(encoding) => encoding,
                Err(_) if encoding_declined => {
                    decline(raw, "encoding");
                    return Ok((base_tail, Vec::new()));
                }
                Err(error) => return Err(error),
            };
            if encoding.has_scene() || !encoding.seed_images.is_empty() {
                if !encoding_declined && !platform::frame_trace::event_enabled(audit::EVENT) {
                    decline(raw, "encoding");
                    return Ok((base_tail, Vec::new()));
                }
                encoding_declined = true;
            }
            encodings.push(encoding);
        }
        let effects = lists
            .iter()
            .map(Program::observation_effects)
            .collect::<Vec<_>>();
        if encoding_declined {
            decline(raw, "encoding");
            audit::declined(base_tail, &Placement::new(&encodings, &effects), raw);
            return Ok((base_tail, Vec::new()));
        }
        if effects
            .iter()
            .any(|effect| effect.support != PointSupport::Exact)
        {
            decline(raw, "effects");
            return Ok((base_tail, Vec::new()));
        }
        let plan_begin =
            platform::frame_trace::event_enabled(audit::EVENT).then(platform::frame_trace::now_ns);
        let placement = Placement::new(&encodings, &effects);
        let mut missing = Ranges::default();
        let candidates = raw
            .iter()
            .filter_map(|slice| {
                let (last_touch, command) = placement.locate(slice)?;
                let command = command?;
                if command.needs_coverage {
                    let (start, end) = extent(slice);
                    missing.insert(start, end);
                }
                Some((slice, last_touch, command))
            })
            .collect::<Vec<_>>();
        placement.subtract_writes(&mut missing);
        // Both ordinals refer to the retained actual physical sequence, after
        // leading counter reductions and before the final host-release companion.
        let mut groups = BTreeMap::<(usize, usize), Vec<PhysicalSlice>>::new();
        for (slice, last_touch, end) in candidates {
            let (start, stop) = extent(slice);
            if end.needs_coverage && missing.overlaps(start, stop) {
                continue;
            }
            // The recorded cut or complete original programme supplies the
            // exact prefix. Last touch excludes every later physical consumer.
            groups
                .entry((last_touch + 1, end.command))
                .or_default()
                .push(slice.clone());
        }
        let native_marker = self.host_points.supported;
        if let Some(begin) = plan_begin {
            platform::frame_trace::event(
                audit::EVENT,
                format_args!(
                    "phase=exact batch_hint={base_tail} programs={} ranges={} endpoints={} uncovered_writer_bytes={} begin_ns={begin} end_ns={}",
                    encodings.len(),
                    raw.len(),
                    groups.len(),
                    missing
                        .ranges()
                        .map(|range| range.end - range.start)
                        .sum::<u64>(),
                    platform::frame_trace::now_ns(),
                ),
            );
        }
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
        // Group keys are ordered. Advance one exact command-count cursor
        // instead of rescanning the complete suffix for every host point.
        let mut suffix: usize = encodings.iter().map(|e| e.command_count()).sum();
        let mut prefix = 0;
        let began =
            platform::frame_trace::event_enabled(audit::EVENT).then(platform::frame_trace::now_ns);
        let mut prefixes = crate::fault::Prefixes::new(&self.preparation.0.fault, groups.len())?;
        let points = groups
            .into_iter()
            .map(|((after, command), spans)| {
                while prefix < after - 1 {
                    suffix -= encodings[prefix].command_count();
                    prefix += 1;
                }
                let report_bytes = spans.iter().map(PhysicalSlice::size).sum();
                Point::prepare(
                    &self.timeline,
                    &mut prefixes,
                    value,
                    after,
                    command,
                    suffix - command,
                    report_bytes,
                    spans,
                    native_marker,
                )
            })
            .collect::<Result<Vec<_>, Error>>();
        match points {
            Ok(points) => {
                if let Some(begin) = began {
                    let (cohorts, bytes, lanes) = prefixes.recorded_storage(points.len());
                    platform::frame_trace::event(
                        audit::EVENT,
                        format_args!(
                            "phase=prefix-storage batch_hint={value} points={} cohorts={cohorts} logical_bytes={bytes} lanes={lanes} begin_ns={begin} end_ns={}",
                            points.len(),
                            platform::frame_trace::now_ns(),
                        ),
                    );
                }
                Ok((value, points))
            }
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

struct Placement<'a> {
    encodings: &'a [&'a Encoding],
    effects: &'a [&'a ObservationEffects],
}

struct Endpoint {
    command: usize,
    needs_coverage: bool,
}

fn extent(slice: &PhysicalSlice) -> (u64, u64) {
    (slice.address(), slice.address() + slice.size())
}

impl<'a> Placement<'a> {
    fn new(encodings: &'a [&'a Encoding], effects: &'a [&'a ObservationEffects]) -> Self {
        Self { encodings, effects }
    }

    fn subtract_writes(&self, missing: &mut Ranges) {
        // The last physical touch is already known for every candidate.
        // Only still-missing demanded bytes need the older writer union.
        for effect in self.effects.iter().rev() {
            let Some(bounds) = missing.bounds() else {
                break;
            };
            effect
                .writes
                .intersections(bounds.start, bounds.end, |start, end| {
                    missing.remove(start, end);
                });
        }
    }

    fn locate(&self, slice: &PhysicalSlice) -> Option<(usize, Option<Endpoint>)> {
        let (start, end) = extent(slice);
        let last = self
            .effects
            .iter()
            .rposition(|effect| effect.touches.overlaps(start, end))?;
        let encoding = self.encodings[last];
        let command = encoding
            .report_cuts
            .iter()
            .find(|cut| cut.covers(slice) && cut.after_command < encoding.command_count())
            .map(|cut| Endpoint {
                command: cut.after_command,
                needs_coverage: false,
            })
            .or_else(|| {
                // Release at the existing last touching programme's end
                // only when there is a real suffix in the original call.
                (last + 1 < self.encodings.len()).then(|| Endpoint {
                    command: encoding.command_count(),
                    needs_coverage: !self.effects[last].writes.covers(start, end),
                })
            });
        Some((last, command))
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
