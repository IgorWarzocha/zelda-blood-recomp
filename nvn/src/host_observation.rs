//! Exact host observations and physical retirement have different owners.
mod native;
use crate::{Error, PhysicalSlice, Submission, context::Context, fault, timeline::Timeline};
use ash::vk;
use std::{
    collections::VecDeque,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const RECHECK_NS: u64 = 1_000_000;

pub(crate) struct Point {
    timeline: Arc<Timeline>,
    pub(crate) value: u64,
    pub(crate) after: usize,
    pub(crate) after_command: usize,
    pub(crate) suffix_commands: usize,
    pub(crate) report_bytes: u64,
    marker: Option<native::Marker>,
    signal: OnceLock<u64>,
    snapshot: fault::Prefix,
    spans: Box<[PhysicalSlice]>,
    observed: AtomicBool,
}

impl Point {
    pub(crate) fn prepare(
        timeline: &Arc<Timeline>,
        prefixes: &mut fault::Prefixes<'_>,
        value: u64,
        after: usize,
        after_command: usize,
        suffix_commands: usize,
        report_bytes: u64,
        spans: Vec<PhysicalSlice>,
        native_marker: bool,
    ) -> Result<Arc<Self>, Error> {
        let marker = native_marker
            .then(|| native::Marker::new(&timeline.ctx))
            .transpose()?;
        let snapshot = prefixes.record(value, |ctx, command| {
            native::release(ctx, command, &spans);
            if let Some(marker) = &marker {
                marker.record(ctx, command);
            }
        })?;
        Ok(Arc::new(Self {
            timeline: timeline.clone(),
            value,
            after,
            after_command,
            suffix_commands,
            report_bytes,
            marker,
            signal: OnceLock::new(),
            snapshot,
            spans: spans.into_boxed_slice(),
            observed: AtomicBool::new(false),
        }))
    }

    pub(crate) fn command(&self) -> vk::CommandBuffer {
        self.snapshot.command()
    }

    pub(crate) fn needs_timeline(&self) -> bool {
        self.marker.is_none()
    }

    pub(crate) fn accept_signal(&self, value: u64) {
        debug_assert!(self.needs_timeline() && value <= self.value);
        assert!(self.signal.set(value).is_ok(), "host point accepted twice");
    }

    fn signal_receipt(&self) -> Result<Option<Submission>, Error> {
        if !self.needs_timeline() {
            return Ok(None);
        }
        let value = *self
            .signal
            .get()
            .ok_or(Error::Invalid("unaccepted host producer point"))?;
        // Only Point may validate the prefix fault snapshot, after its host
        // acquire. This receipt is solely the physical semaphore wait target.
        Ok(Some(Submission {
            timeline: self.timeline.clone(),
            value,
            trace_accepted_ns: 0,
            verdict: None,
            released_timestamps: None,
            host_points: None,
            event_points: None,
        }))
    }

    fn covers(&self, slice: &PhysicalSlice) -> bool {
        self.spans.iter().any(|original| {
            Arc::ptr_eq(&original.span.buffer, &slice.span.buffer)
                && original.span.offset <= slice.span.offset
                && slice.span.offset + slice.span.len <= original.span.offset + original.span.len
        })
    }

    fn completed(&self) -> Result<bool, Error> {
        self.timeline.check_alive()?;
        let observed = self.observed.load(Ordering::Acquire);
        if !observed {
            let ready = if let Some(marker) = &self.marker {
                self.timeline.track(marker.completed())?
            } else {
                self.signal_receipt()?
                    .expect("timeline host point")
                    .wait_physical(0)?
            };
            if !ready {
                return Ok(false);
            }
        }
        // Also fence the observed-ready path: another CPU still needs to
        // order its WB atomic load before any WC snapshot/raw payload load.
        native::acquire_host_reads();
        // Read only the immutable prefix copy. A later software shader fault
        // belongs to its later snapshot and cannot change this result.
        self.timeline.track(self.snapshot.verify())?;
        if !observed {
            let ready = platform::frame_trace::event_enabled("nvn_host_point_ready")
                .then(platform::frame_trace::now_ns);
            if !self.observed.swap(true, Ordering::Release)
                && let Some(ready_ns) = ready
            {
                let physical_complete = self.timeline.completed()? >= self.value;
                platform::frame_trace::event(
                    "nvn_host_point_ready",
                    format_args!(
                        "batch={} after_program={} after_command={} report_bytes={} ready_ns={ready_ns} physical_complete={physical_complete}",
                        self.value, self.after, self.after_command, self.report_bytes,
                    ),
                );
            }
        }
        Ok(true)
    }
}

/// Readiness for one admitted host consumer. The exact native event or
/// timeline signal is not a lease-retirement receipt; physical() keeps the
/// original whole-batch owner.
#[derive(Clone)]
pub struct HostObservation {
    physical: Submission,
    point: Option<Arc<Point>>,
}

impl From<Submission> for HostObservation {
    fn from(physical: Submission) -> Self {
        Self {
            physical,
            point: None,
        }
    }
}

impl HostObservation {
    pub fn value(&self) -> u64 {
        self.physical.value()
    }

    pub fn physical(&self) -> &Submission {
        &self.physical
    }

    /// One-based programme ordinal in the accepted physical sequence.
    /// producer_command() gives the exact boundary inside that programme.
    pub fn producer_position(&self) -> Option<usize> {
        self.point.as_ref().map(|point| point.after)
    }

    pub fn producer_command(&self) -> Option<usize> {
        self.point.as_ref().map(|point| point.after_command)
    }

    pub fn report_bytes(&self) -> u64 {
        self.point.as_ref().map_or(0, |point| point.report_bytes)
    }

    pub fn same_timeline(&self, other: &Self) -> bool {
        self.physical.same_timeline(&other.physical)
    }

    fn order_value(&self) -> u64 {
        self.point
            .as_ref()
            .and_then(|point| point.signal.get().copied())
            .unwrap_or_else(|| self.value())
    }

    pub(crate) fn wait_target(&self) -> Result<Submission, Error> {
        if let Some(point) = &self.point
            && let Some(receipt) = point.signal_receipt()?
        {
            return Ok(receipt);
        }
        Ok(self.physical.clone())
    }

    pub fn precedes(&self, other: &Self) -> bool {
        (
            self.order_value(),
            self.producer_position().unwrap_or(usize::MAX),
            self.producer_command().unwrap_or(usize::MAX),
        ) < (
            other.order_value(),
            other.producer_position().unwrap_or(usize::MAX),
            other.producer_command().unwrap_or(usize::MAX),
        )
    }

    pub fn completed(&self) -> Result<bool, Error> {
        match &self.point {
            Some(point) => {
                let complete = point.completed()?;
                if !complete && self.physical.timeline.observed() >= self.value() {
                    // Retirement can observe the tail after the point poll.
                    // Diagnose a missing signal only with a post-tail poll.
                    if point.completed()? {
                        return Ok(true);
                    }
                    return Err(Error::Invalid(
                        "retired host producer point remained incomplete",
                    ));
                }
                Ok(complete)
            }
            None => self.physical.completed(),
        }
    }

    /// Diagnostic physical progress only; never lends the tail's fault verdict.
    pub fn physical_completed(&self) -> Result<bool, Error> {
        self.physical.wait_physical(0)
    }

    pub fn wait_timeout(&self, nanoseconds: u64) -> Result<bool, Error> {
        let Some(point) = &self.point else {
            return self.physical.wait_timeout(nanoseconds);
        };
        if let Some(signal) = point.signal_receipt()? {
            return Ok(signal.wait_physical(nanoseconds)? && self.completed()?);
        }
        let start = Instant::now();
        let budget = Duration::from_nanos(nanoseconds);
        loop {
            if self.completed()? {
                return Ok(true);
            }
            let remaining = budget.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Ok(false);
            }
            let ns = remaining.as_nanos().min(u128::from(RECHECK_NS)) as u64;
            if self.physical.wait_physical(ns)? && !self.completed()? {
                return Err(Error::Invalid(
                    "retired host producer point remained incomplete",
                ));
            }
        }
    }

    pub(crate) fn recheck_ns(&self, ns: u64) -> u64 {
        if self
            .point
            .as_ref()
            .is_some_and(|point| !point.needs_timeline())
        {
            ns.min(RECHECK_NS)
        } else {
            ns
        }
    }
}

impl Submission {
    /// Internal boundaries where an admitted raw observation starts or ends.
    /// Offsets are relative to this slice. The caller must still qualify each
    /// resulting interval against its current backing/alias owner.
    pub fn host_observation_boundaries(&self, slice: &PhysicalSlice) -> Vec<u64> {
        let Some(points) = self
            .host_points
            .as_ref()
            .and_then(crate::timeline::HostPointsSlot::as_slice)
        else {
            return Vec::new();
        };
        let start = slice.span.offset;
        let end = start + slice.span.len;
        let mut boundaries = Vec::new();
        for point in points.iter() {
            for original in point
                .spans
                .iter()
                .filter(|original| Arc::ptr_eq(&original.span.buffer, &slice.span.buffer))
            {
                let lo = original.span.offset;
                let hi = lo + original.span.len;
                if start < lo && lo < end {
                    boundaries.push(lo - start);
                }
                if start < hi && hi < end {
                    boundaries.push(hi - start);
                }
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup();
        boundaries
    }

    /// A candidate only: the host alias owner must still prove the original
    /// byte authority, writer receipt, CPU history and exact native read.
    pub fn host_observation(&self, slice: &PhysicalSlice) -> Option<HostObservation> {
        let point = self
            .host_points
            .as_ref()
            .and_then(crate::timeline::HostPointsSlot::as_slice)?
            .iter()
            .find(|point| point.covers(slice))?;
        debug_assert_eq!(point.value, self.value);
        Some(HostObservation {
            physical: self.clone(),
            point: Some(point.clone()),
        })
    }
}

/// Strong device ownership lasts to the whole physical tail even if every
/// observer drops early. Observer clones may keep an already retired point.
pub(crate) struct Points {
    pub(crate) supported: bool,
    pending: VecDeque<(u64, Arc<[Arc<Point>]>)>,
}

impl Points {
    pub(crate) fn new(ctx: &Context) -> Self {
        Self {
            supported: native::supported(ctx),
            pending: VecDeque::new(),
        }
    }

    pub(crate) fn retain(&mut self, value: u64, points: Arc<[Arc<Point>]>) {
        if !points.is_empty() {
            self.pending.push_back((value, points));
        }
    }

    pub(crate) fn retire(&mut self, value: u64) {
        while self.pending.front().is_some_and(|(tail, _)| *tail <= value) {
            self.pending.pop_front();
        }
    }
}
