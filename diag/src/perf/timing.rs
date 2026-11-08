//! Waits and counts for the open frame, handed to the frame-time period on present.

use super::count::{CountKind, PerfCounts};
use super::period::{FrameSummary, FrameWaits, Period};
use super::wait::{WaitKind, WAIT_KINDS};
use crate::HostNanos;

/// Performance overlay mode: off, frames per second, or the full counter overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Overlay {
    Off,
    Fps,
    Full,
}

/// Overlay selection and the frame-time period.
///
/// The caller serializes access. Counts and waits are recorded whenever the
/// caller reports them; the overlay mode does not drop samples.
#[derive(Clone, Debug)]
pub struct Timing {
    overlay: Overlay,
    counts: PerfCounts,
    open_waits: [HostNanos; WAIT_KINDS],
    last_frame: Option<FrameWaits>,
    period: Period,
    closed: Option<FrameSummary>,
}

impl Timing {
    pub const fn new(overlay: Overlay) -> Self {
        Self {
            overlay,
            counts: PerfCounts::new(),
            open_waits: [HostNanos::new(0); WAIT_KINDS],
            last_frame: None,
            period: Period::new(),
            closed: None,
        }
    }

    pub const fn overlay(&self) -> Overlay {
        self.overlay
    }

    /// The menu and F10 share this. Samples already taken stay in the period.
    pub fn set_overlay(&mut self, overlay: Overlay) {
        self.overlay = overlay;
    }

    pub const fn counts(&self) -> PerfCounts {
        self.counts
    }

    /// Waits accumulated since the previous counted present, or since the arming present.
    pub const fn open_waits(&self) -> [HostNanos; WAIT_KINDS] {
        self.open_waits
    }

    /// The latest counted present, including one that just closed a 60 s period.
    pub const fn last_frame(&self) -> Option<FrameWaits> {
        self.last_frame
    }

    pub fn add_wait(&mut self, kind: WaitKind, elapsed: HostNanos) {
        let index = kind.index();
        self.open_waits[index] =
            HostNanos::new(self.open_waits[index].get().saturating_add(elapsed.get()));
    }

    pub fn add_count(&mut self, kind: CountKind) {
        let next = self.counts.get(kind).saturating_add(1);
        self.counts = self.counts.set(kind, next);
    }

    /// Records one present.
    ///
    /// The first call only starts the period, matching a first present that has
    /// no previous timestamp. Later calls histogram `sample.interval`. Waits
    /// stored for that frame are `sample.waits` plus whatever [`Self::add_wait`]
    /// accumulated since the previous present. Pass zeros in the sample when the
    /// waits were already reported through `add_wait`.
    pub fn note_present(&mut self, sample: FrameWaits) {
        if self.period.arm() {
            self.open_waits = [HostNanos::new(0); WAIT_KINDS];
            return;
        }
        let recorded = self.take_frame(sample);
        self.last_frame = Some(recorded);
        if let Some(closed) = self.period.push(recorded) {
            self.closed = Some(closed);
        }
    }

    /// The open period. An armed period with no counted present is all zeros.
    pub fn summary(&self) -> FrameSummary {
        self.period.summary()
    }

    /// The latest period that reached 60 s. A newer close replaces it.
    pub const fn closed_summary(&self) -> Option<FrameSummary> {
        self.closed
    }

    fn take_frame(&mut self, sample: FrameWaits) -> FrameWaits {
        let mut waits = sample.waits;
        let mut index = 0;
        while index < WAIT_KINDS {
            waits[index] = HostNanos::new(
                waits[index]
                    .get()
                    .saturating_add(self.open_waits[index].get()),
            );
            index += 1;
        }
        self.open_waits = [HostNanos::new(0); WAIT_KINDS];
        FrameWaits { waits, ..sample }
    }
}
