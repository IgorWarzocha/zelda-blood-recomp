//! Present ring plus the trigger watch. Samples land before triggers are considered.

use std::fmt;

use super::ring::Ring;
use super::sample::{FlightDump, RingCapacity, Sample, Trigger};
use super::watch::Watch;
use crate::{Error, HostNanos, PresentFrame};

/// Ring of recent presents.
///
/// The caller serializes access. Present ordinals are expected to move forward.
/// `Sample::at` is the monotonic host time used for the spike gap.
pub struct Recorder {
    ring: Ring,
    watch: Watch,
}

impl fmt::Debug for Recorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Recorder")
            .field("capacity", &self.ring.capacity())
            .field("recorded", &self.ring.recorded())
            .field("len", &self.ring.len())
            .field("thumbnails", &self.ring.thumbnail_count())
            .field("pending", &self.watch.pending_trigger())
            .field("dumps", &self.watch.queued())
            .finish()
    }
}

impl Recorder {
    pub fn new(capacity: RingCapacity) -> Self {
        Self {
            ring: Ring::new(capacity),
            watch: Watch::new(),
        }
    }

    pub const fn capacity(&self) -> RingCapacity {
        self.ring.capacity()
    }

    pub fn len(&self) -> usize {
        self.ring.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }

    pub const fn recorded(&self) -> u64 {
        self.ring.recorded()
    }

    /// Oldest first.
    pub fn get(&self, oldest_index: usize) -> Option<&Sample> {
        self.ring.get(oldest_index)
    }

    pub fn samples(&self) -> impl Iterator<Item = &Sample> {
        self.ring.iter()
    }

    /// `threshold` of zero disables the spike trigger. Any other value replaces it.
    pub fn set_spike(&mut self, threshold: HostNanos) {
        self.watch.set_spike(threshold);
    }

    pub fn add_at_frame(&mut self, frame: PresentFrame) -> Result<(), Error> {
        self.watch.add_at_frame(frame)
    }

    /// Level sampled by the next [`Self::record`]. A press is the rising edge.
    pub fn set_operator_key(&mut self, down: bool) {
        self.watch.set_operator_key(down);
    }

    pub fn pending_trigger(&self) -> Option<Trigger> {
        self.watch.pending_trigger()
    }

    /// Oldest completed snapshot. The queue keeps the four newest.
    pub fn take_dump(&mut self) -> Option<FlightDump> {
        self.watch.take_dump()
    }

    pub fn record(&mut self, sample: Sample) {
        self.ring.push(sample);
        let due = self
            .watch
            .note(sample, self.ring.recorded(), self.ring.capacity());
        if due {
            let samples = self.ring.copy_samples();
            self.watch.snapshot(samples);
        }
    }

    /// Copies `rgba` for a present still in the ring. A later store replaces it.
    pub fn store_thumbnail(&mut self, frame: PresentFrame, rgba: &[u8]) -> Result<(), Error> {
        self.ring.store_thumbnail(frame, rgba)
    }

    /// Copies the stored thumbnail into `rgba`.
    pub fn read_thumbnail(&self, frame: PresentFrame, rgba: &mut [u8]) -> Result<(), Error> {
        self.ring.read_thumbnail(frame, rgba)
    }
}
