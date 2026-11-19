//! Retain destination geometry, not writer admission or canonical authority.
use super::*;
use crate::native::DeviceSession;
use crate::native::asynchronous::writers::{WriteIndex, WriteReservations};
use crate::recording::Commands;
use std::sync::Arc;

type Interval = (u64, u64);

struct Cursor {
    command: usize,
    offset: usize,
    extent: Option<Interval>,
}

enum Geometry {
    Direct(Vec<Interval>),
    Indexed {
        index: Arc<WriteIndex>,
        ranges: usize,
    },
}

pub(in crate::native::asynchronous) struct ReplayWrites {
    first: usize,
    // Device-only reports also need successful catalogue resolution.
    last_report: Option<(usize, u64)>,
    cursors: Vec<Cursor>,
    geometry: Geometry,
}

impl ReplayWrites {
    fn build(runtime: &DeviceSession, commands: &Commands, first: usize) -> Result<Self, Error> {
        let mut last_report = None;
        let mut cursors = Vec::new();
        let mut intervals = Vec::new();
        let mut catalog = None;
        // Resolve only the original admission suffix and in its original
        // order. Do not cache failed/partial plans or move faults to enqueue.
        for (cursor, command) in commands.cpu_writes(first) {
            let offset = intervals.len();
            match command {
                Body::SignalEvent(signal) => {
                    let address = signal.storage.value();
                    intervals.push((address, address.checked_add(4).ok_or(Error::Argument)?));
                }
                Body::ReportCounter(counter) => {
                    let catalog = match catalog {
                        Some(ref catalog) => catalog,
                        None => catalog.insert(runtime.pool_catalog()?),
                    };
                    let address = counter.address.value();
                    let spans = catalog.spans(address, 16).map_err(|error| {
                        error.context(format!("resolve GPU range {address:#x}+0x10"))
                    })?;
                    last_report = Some((cursor, catalog.mapping_generation()));
                    for span in spans {
                        if let Some(base) = span.cpu_address {
                            intervals
                                .push((base, base.checked_add(span.size).ok_or(Error::Argument)?));
                        }
                    }
                }
                _ => continue,
            }
            if offset != intervals.len() {
                cursors.push(Cursor {
                    command: cursor,
                    offset,
                    extent: None,
                });
            }
        }
        Ok(Self {
            first,
            last_report,
            cursors,
            geometry: Geometry::Direct(intervals),
        })
    }

    fn reusable(&self, runtime: &DeviceSession, first: usize) -> Result<bool, Error> {
        if first < self.first {
            return Ok(false);
        }
        if let Some((cursor, generation)) = self.last_report
            && cursor >= first
        {
            return Ok(runtime.pool_catalog()?.mapping_generation() == generation);
        }
        Ok(true)
    }

    fn suffix(
        &mut self,
        first: usize,
        reused: bool,
    ) -> (WriteReservations<'_>, usize, &'static str) {
        // A suspended current command has not retired. Its releases stay
        // reserved; earlier ones must never move to a newer prefix epoch.
        let slot = self
            .cursors
            .partition_point(|cursor| cursor.command < first);
        let Some(offset) = self.cursors.get(slot).map(|cursor| cursor.offset) else {
            return (WriteReservations::Direct(&[]), 0, "empty");
        };
        let mut built_index = false;
        // A one-loan job takes the ordinary path, without paying for an
        // index it cannot reuse. Build once, outside the writer coordinator.
        if reused && let Geometry::Direct(intervals) = &self.geometry {
            let _trace = platform::frame_trace::Span::begin(
                "replay_write_index_build",
                format_args!(
                    "plan_ranges={} suffix_ranges={}",
                    intervals.len(),
                    intervals.len() - offset
                ),
            );
            let mut end = intervals.len();
            let mut extent: Option<Interval> = None;
            for cursor in self.cursors.iter_mut().rev() {
                for &(lo, hi) in &intervals[cursor.offset..end] {
                    if lo < hi {
                        extent = Some(extent.map_or((lo, hi), |(a, b)| (a.min(lo), b.max(hi))));
                    }
                }
                cursor.extent = extent;
                end = cursor.offset;
            }
            let index = WriteIndex::build(intervals);
            if platform::frame_trace::active() {
                platform::frame_trace::event(
                    "replay_write_index_shape",
                    format_args!("ranges={} runs={}", intervals.len(), index.run_count()),
                );
            }
            self.geometry = Geometry::Indexed {
                index,
                ranges: intervals.len(),
            };
            built_index = true;
        }

        match &self.geometry {
            Geometry::Direct(intervals) => (
                WriteReservations::Direct(&intervals[offset..]),
                intervals.len() - offset,
                "direct",
            ),
            Geometry::Indexed { index, ranges } => {
                let Some(extent) = self.cursors[slot].extent else {
                    return (WriteReservations::Direct(&[]), ranges - offset, "empty");
                };
                (
                    WriteReservations::Suffix(index.suffix(offset, extent)),
                    ranges - offset,
                    if built_index {
                        "index-build"
                    } else {
                        "index-reuse"
                    },
                )
            }
        }
    }
}

impl DeviceSession {
    pub(super) fn admit_replay_writes(
        &self,
        queue: u64,
        job: &mut Job,
    ) -> Result<Option<WriteAdmission>, Error> {
        let present_interval;
        let (reservations, ranges, plan, ledger) = match &job.kind {
            Kind::Commands { commands, .. } => {
                let first = self
                    .renderer
                    .as_ref()
                    .ok_or(Error::Argument)?
                    .submission_cursor(queue, job.ticket)?;
                let (plan, reused) = match &mut job.replay_writes {
                    Some(plan) if plan.reusable(self, first)? => (plan, true),
                    cache => (
                        cache.insert(ReplayWrites::build(self, commands, first)?),
                        false,
                    ),
                };
                let (reservations, ranges, ledger) = plan.suffix(first, reused);
                (
                    reservations,
                    ranges,
                    if reused { "reuse" } else { "build" },
                    ledger,
                )
            }
            Kind::Present(present) if present.retained.is_some() || self.frame_dump.is_some() => {
                let address = present.window.checked_add(80).ok_or(Error::Argument)?;
                present_interval = (address, address.checked_add(8).ok_or(Error::Argument)?);
                (
                    WriteReservations::Direct(std::slice::from_ref(&present_interval)),
                    1,
                    "present",
                    "direct",
                )
            }
            Kind::Present(_) => (WriteReservations::Direct(&[]), 0, "present", "empty"),
        };
        // No catalogue guard crosses into the live writer transaction.
        Ok(self
            .begin_replay_pending_writes(reservations)?
            .map(|epoch| WriteAdmission {
                epoch,
                plan,
                ranges,
                ledger,
            }))
    }
}
