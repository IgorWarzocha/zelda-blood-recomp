//! Exact host observations and physical retirement have different owners.
mod native;
use crate::{Error, PhysicalSlice, Submission, context::Context, fault, timeline::Timeline};
use ash::vk;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const RECHECK_NS: u64 = 1_000_000;

pub(crate) struct Point {
    timeline: Arc<Timeline>,
    pub(crate) value: u64,
    pub(crate) after: usize,
    marker: native::Marker,
    snapshot: Arc<fault::Snapshot>,
    spans: Box<[PhysicalSlice]>,
    observed: AtomicBool,
}

impl Point {
    pub(crate) fn prepare(
        timeline: &Arc<Timeline>,
        bank: &Arc<fault::Bank>,
        value: u64,
        after: usize,
        spans: Vec<PhysicalSlice>,
    ) -> Result<Arc<Self>, Error> {
        let marker = native::Marker::new(&timeline.ctx)?;
        let snapshot = fault::Snapshot::prefix(bank, value, |ctx, command| {
            marker.record(ctx, command, &spans)
        })?;
        Ok(Arc::new(Self {
            timeline: timeline.clone(),
            value,
            after,
            marker,
            snapshot,
            spans: spans.into_boxed_slice(),
            observed: AtomicBool::new(false),
        }))
    }

    pub(crate) fn command(&self) -> vk::CommandBuffer {
        self.snapshot.command()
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
        if !self.observed.load(Ordering::Acquire)
            && !self.timeline.track(self.marker.completed())?
        {
            return Ok(false);
        }
        // The qualified x86 host observes the real event load before reading
        // coherent mapped outputs. Also prevent compiler motion across the
        // device-query boundary before publishing readiness to another thread.
        std::sync::atomic::fence(Ordering::Acquire);
        // Read only the immutable prefix copy. A later software shader fault
        // belongs to its later snapshot and cannot change this result.
        self.timeline.track(self.snapshot.verify())?;
        self.observed.store(true, Ordering::Release);
        Ok(true)
    }
}

/// Readiness for one admitted host consumer. This is never a queue signal or a
/// lease-retirement receipt; physical() keeps the original whole-batch owner.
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

    pub fn producer_position(&self) -> Option<usize> {
        self.point.as_ref().map(|point| point.after)
    }

    pub fn same_timeline(&self, other: &Self) -> bool {
        self.physical.same_timeline(&other.physical)
    }

    pub fn precedes(&self, other: &Self) -> bool {
        (self.value(), self.producer_position().unwrap_or(usize::MAX))
            < (
                other.value(),
                other.producer_position().unwrap_or(usize::MAX),
            )
    }

    pub fn completed(&self) -> Result<bool, Error> {
        match &self.point {
            Some(point) => {
                let complete = point.completed()?;
                if !complete && self.physical.timeline.observed() >= self.value() {
                    return Err(Error::Invalid("retired host point event remained unset"));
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
        if self.point.is_none() {
            return self.physical.wait_timeout(nanoseconds);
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
                return Err(Error::Invalid("retired host point event remained unset"));
            }
        }
    }

    pub(crate) fn recheck_ns(&self, ns: u64) -> u64 {
        if self.point.is_some() {
            ns.min(RECHECK_NS)
        } else {
            ns
        }
    }
}

impl Submission {
    /// A candidate only: the host alias owner must still prove the original
    /// byte authority, writer receipt, CPU history and exact native read.
    pub fn host_observation(&self, slice: &PhysicalSlice) -> Option<HostObservation> {
        let point = self
            .host_points
            .as_deref()?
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
