//! Join original CPU demand with retained admitted physical effects once.
//! Query reductions have already been placed in this exact physical sequence.
use super::*;
use crate::{
    PhysicalSlice,
    host_observation::Point,
    program::{Encoding, PointSupport},
};
use std::collections::BTreeMap;

mod demand {
    //! Index only the original blocked fragments. Touches nominate command
    //! positions; the separate byte union proves complete writer coverage.
    use super::{PhysicalSlice, extent};
    use crate::hazards::Ranges;

    struct Row {
        start: u64,
        end: u64,
        max_end: u64,
        original: usize,
    }

    pub(super) struct Demand {
        rows: Vec<Row>,
        last: Vec<Option<usize>>,
        missing: Ranges,
    }

    impl Demand {
        pub(super) fn new(raw: &[PhysicalSlice]) -> Self {
            let mut rows: Vec<_> = raw
                .iter()
                .enumerate()
                .map(|(original, span)| {
                    let (start, end) = extent(span);
                    Row {
                        start,
                        end,
                        max_end: end,
                        original,
                    }
                })
                .collect();
            rows.sort_unstable_by_key(|row| row.start);
            let mut missing = Ranges::default();
            let mut max_end = 0;
            for row in &mut rows {
                missing.insert(row.start, row.end);
                max_end = max_end.max(row.end);
                row.max_end = max_end;
            }
            Self {
                rows,
                last: vec![None; raw.len()],
                missing,
            }
        }

        pub(super) fn observe(&mut self, program: usize, start: u64, end: u64, write: bool) {
            if end <= self.rows[0].start || start >= self.rows.last().unwrap().max_end {
                return;
            }
            // Prefix maxima keep a short search even for overlapping fragments,
            // without mistaking a bounding envelope for any individual demand.
            let first = self.rows.partition_point(|row| row.max_end <= start);
            let mut touched = false;
            for row in &self.rows[first..] {
                if row.start >= end {
                    break;
                }
                if row.end > start {
                    self.last[row.original] = Some(program);
                    touched = true;
                }
            }
            if write && touched {
                self.missing.remove(start, end);
            }
        }

        pub(super) fn lend(&mut self, program: usize, touches: &Ranges, writes: &Ranges) {
            for row in &self.rows {
                if touches.overlaps(row.start, row.end) {
                    self.last[row.original] = Some(program);
                }
            }
            if let Some(bounds) = self.missing.bounds() {
                writes.intersections(bounds.start, bounds.end, |lo, hi| {
                    self.missing.remove(lo, hi)
                });
            }
        }

        pub(super) fn last(&self, original: usize) -> Option<usize> {
            self.last[original]
        }

        pub(super) fn missing(&self) -> &Ranges {
            &self.missing
        }
    }
}
use demand::Demand;

impl Device {
    /// Scheduling permission only. The accepted physical sequence and current
    /// CPU publication still have to establish their own exact proofs.
    pub fn can_nominate_report_points(&self) -> bool {
        self.new_images.is_empty() && !self.preparation.0.fault.tracing()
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
        for program in lists {
            let encoding = program.0.encoding()?;
            if encoding.has_scene() || !encoding.seed_images.is_empty() {
                decline(raw, "encoding");
                return Ok((base_tail, Vec::new()));
            }
            encodings.push(encoding);
        }
        let mut demand = Demand::new(raw);
        for (prog_index, program) in lists.iter().enumerate() {
            if let Some(effect) = program.cached_observation_effects() {
                if effect.support != PointSupport::Exact {
                    decline(raw, "effects");
                    return Ok((base_tail, Vec::new()));
                }
                demand.lend(prog_index, &effect.touches, &effect.writes);
                continue;
            }
            if !program.visit_observation_buffers(|start, end, write| {
                demand.observe(prog_index, start, end, write);
            }) {
                decline(raw, "effects");
                return Ok((base_tail, Vec::new()));
            }
        }
        // Both ordinals refer to the retained actual physical sequence, after
        // leading counter reductions and before the final host-release companion.
        let mut groups = BTreeMap::<(usize, usize), Vec<PhysicalSlice>>::new();
        for (i, slice) in raw.iter().enumerate() {
            let Some(last) = demand.last(i) else { continue };
            let Some(end) = endpoint(encodings[last], slice, last + 1 < encodings.len()) else {
                continue;
            };
            if end.needs_coverage {
                // Coverage by the last programme implies coverage by the
                // union. Earlier writers may supply only the missing pieces.
                let (start, stop) = extent(slice);
                if demand.missing().overlaps(start, stop) {
                    continue;
                }
            }
            // The recorded cut or complete original programme supplies the
            // exact prefix. Last touch excludes every later physical consumer.
            groups
                .entry((last + 1, end.command))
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
        // Group keys are ordered. Advance one exact command-count cursor
        // instead of rescanning the complete suffix for every host point.
        let mut suffix: usize = encodings.iter().map(|e| e.command_count()).sum();
        let mut prefix = 0;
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

struct Endpoint {
    command: usize,
    needs_coverage: bool,
}

fn extent(slice: &PhysicalSlice) -> (u64, u64) {
    (slice.address(), slice.address() + slice.size())
}

fn endpoint(encoding: &Encoding, slice: &PhysicalSlice, has_suffix: bool) -> Option<Endpoint> {
    encoding
        .report_cuts
        .iter()
        .find(|cut| cut.covers(slice) && cut.after_command < encoding.command_count())
        .map(|cut| Endpoint {
            command: cut.after_command,
            needs_coverage: false,
        })
        .or_else(|| {
            has_suffix.then(|| Endpoint {
                command: encoding.command_count(),
                needs_coverage: true,
            })
        })
}

fn decline(raw: &[PhysicalSlice], reason: &str) {
    if !raw.is_empty() {
        platform::frame_trace::event(
            "nvn_host_point_decline",
            format_args!("reason={reason} ranges={}", raw.len()),
        );
    }
}
