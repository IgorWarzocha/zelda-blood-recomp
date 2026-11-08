//! Recent-present ring from `runtime/flight.c`.
//!
//! A record is one present: interval, render-thread waits, and event counts.
//! Thumbnails are 320 by 180 RGBA. Writing a dump is not wired.

use crate::perf::{PerfCounts, WAIT_KINDS};
use crate::{Error, HostNanos, PresentFrame};

pub const THUMB_WIDTH: u32 = 320;
pub const THUMB_HEIGHT: u32 = 180;
pub const THUMB_RGBA_BYTES: usize = (THUMB_WIDTH as usize) * (THUMB_HEIGHT as usize) * 4;

/// Ring length accepted by `flight_init`: 64 to 7200 presents, default 600.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct RingCapacity(u16);

impl RingCapacity {
    pub const MIN_FRAMES: u16 = 64;
    pub const MAX_FRAMES: u16 = 7200;
    pub const DEFAULT: Self = Self(600);

    pub const fn new(frames: u16) -> Option<Self> {
        if frames >= Self::MIN_FRAMES && frames <= Self::MAX_FRAMES {
            Some(Self(frames))
        } else {
            None
        }
    }

    pub const fn get(self) -> u16 {
        self.0
    }
}

/// Why a ring dump was asked for. The dump itself is not wired.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Trigger {
    /// Operator request while the game window has focus.
    Operator,
    /// Present interval longer than the configured spike.
    Spike { interval: HostNanos },
    /// Present ordinal named ahead of time.
    AtFrame(PresentFrame),
}

/// One present stored in the ring.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Sample {
    pub frame: PresentFrame,
    pub at: HostNanos,
    pub interval: HostNanos,
    pub blocked: [HostNanos; WAIT_KINDS],
    pub submits: u32,
    pub passes: u32,
    pub draws: u32,
    pub draws_seen: u32,
    pub clears: u32,
    pub copies: u32,
    pub dispatches: u32,
    pub shaders_translated: u32,
    pub counts: PerfCounts,
}

/// Capacity of the ring. `record` and thumbnail reads do not store or copy yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Recorder {
    capacity: RingCapacity,
}

impl Recorder {
    pub const fn new(capacity: RingCapacity) -> Self {
        Self { capacity }
    }

    pub const fn capacity(self) -> RingCapacity {
        self.capacity
    }

    pub const fn record(self, sample: Sample) -> Result<Self, Error> {
        let _sample = (self.capacity, sample);
        Err(Error::Unimplemented)
    }

    /// `rgba` is the destination for `THUMB_RGBA_BYTES` of tightly packed RGBA.
    /// The stub does not write it.
    pub fn read_thumbnail(self, frame: PresentFrame, rgba: &mut [u8]) -> Result<(), Error> {
        let _read = (self.capacity, frame, rgba.len());
        Err(Error::Unimplemented)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_matches_the_flight_init_clamp() {
        assert_eq!(RingCapacity::DEFAULT.get(), 600);
        assert!(RingCapacity::new(63).is_none());
        assert_eq!(RingCapacity::new(64).unwrap().get(), 64);
        assert_eq!(RingCapacity::new(7200).unwrap().get(), 7200);
        assert!(RingCapacity::new(7201).is_none());
    }

    #[test]
    fn thumbnail_byte_count_is_320_by_180_rgba() {
        assert_eq!(THUMB_RGBA_BYTES, 320 * 180 * 4);
    }
}
