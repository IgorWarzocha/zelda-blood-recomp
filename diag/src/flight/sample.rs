//! Present samples, ring capacity, and dump triggers.

use crate::perf::{PerfCounts, WAIT_KINDS};
use crate::{HostNanos, PresentFrame};

pub const THUMB_WIDTH: u32 = 320;
pub const THUMB_HEIGHT: u32 = 180;
pub const THUMB_RGBA_BYTES: usize = (THUMB_WIDTH as usize) * (THUMB_HEIGHT as usize) * 4;

/// Presents named ahead of time. `TOTK_FLIGHT_AT` keeps this many.
pub const AT_FRAME_CAP: usize = 16;

/// Presents kept after a trigger, unless the ring is shorter (`FLIGHT_POST`).
pub const POST_PRESENTS: u64 = 30;

/// Minimum gap between accepted spike triggers.
pub const SPIKE_GAP: HostNanos = HostNanos::new(10_000_000_000);

/// Default spike threshold: 100 ms. Zero turns the spike trigger off.
pub const DEFAULT_SPIKE: HostNanos = HostNanos::new(100_000_000);

/// Spike triggers wait until this many records have been stored.
pub const SPIKE_ARM_RECORDS: u64 = 30;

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

/// How many presents after the trigger frame are included before the snapshot.
///
/// `flight.c` uses `min(FLIGHT_POST, ring_len / 4)`.
pub const fn aftermath(capacity: RingCapacity) -> u64 {
    let quarter = u64::from(capacity.get()) / 4;
    if POST_PRESENTS < quarter {
        POST_PRESENTS
    } else {
        quarter
    }
}

/// Why a ring dump was asked for.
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
///
/// `counts` are this present's increments, the differences `flight_frame` stores,
/// not the running totals those differences come from.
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

/// In-memory snapshot of the ring when a trigger's aftermath has been recorded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlightDump {
    pub why: Trigger,
    pub trigger_frame: PresentFrame,
    pub trigger_interval: HostNanos,
    pub samples: Vec<Sample>,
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

    #[test]
    fn aftermath_is_thirty_presents_or_a_quarter_of_a_short_ring() {
        let short = RingCapacity::new(64).unwrap();
        let normal = RingCapacity::new(600).unwrap();
        assert_eq!(aftermath(short), 16);
        assert_eq!(aftermath(normal), POST_PRESENTS);
    }
}
