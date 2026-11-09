//! One 60 s frame-time period: histogram, slow-frame counts, and the worst frames.

use super::wait::WAIT_KINDS;
use crate::{HostNanos, PresentFrame};

/// How many of the worst frames a summary keeps (`FT_WORST` in `runtime/perf.c`).
pub const WORST_FRAMES: usize = 5;

/// Histogram bin width. `FT_BINS` covers 0.25 ms steps up to 256 ms.
pub const BIN_NS: u64 = 250_000;

/// Slow-frame histogram bins (`FT_BINS`).
pub const BINS: usize = 1024;

/// A frame enters the over-25 ms count and the worst list only above this.
pub const OVER_25_NS: u64 = 25_000_000;

/// A frame counts as over 50 ms only above this.
pub const OVER_50_NS: u64 = 50_000_000;

/// A frame counts as over 100 ms only above this.
pub const OVER_100_NS: u64 = 100_000_000;

/// Open period length (`FT_PERIOD_NS`). The crossing frame stays in the closed period.
pub const PERIOD_NS: u64 = 60_000_000_000;

/// One presented frame's interval and the render thread's waits inside it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FrameWaits {
    pub frame: PresentFrame,
    pub interval: HostNanos,
    pub waits: [HostNanos; WAIT_KINDS],
    pub replay: HostNanos,
}

/// Published frame-time summary for one period.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FrameSummary {
    pub frames: u64,
    pub mean_interval: HostNanos,
    pub low_1pct: HostNanos,
    pub over_25ms: u64,
    pub over_50ms: u64,
    pub over_100ms: u64,
    pub worst: [Option<FrameWaits>; WORST_FRAMES],
}

/// One open 60 s period. The first present only starts it.
#[derive(Clone, Debug)]
pub struct Period {
    started: bool,
    frames: u64,
    sum: u64,
    over_25: u64,
    over_50: u64,
    over_100: u64,
    hist: [u64; BINS],
    worst: [Option<FrameWaits>; WORST_FRAMES],
    nworst: usize,
}

impl Period {
    pub const fn new() -> Self {
        Self {
            started: false,
            frames: 0,
            sum: 0,
            over_25: 0,
            over_50: 0,
            over_100: 0,
            hist: [0; BINS],
            worst: [None; WORST_FRAMES],
            nworst: 0,
        }
    }

    /// The first present has no interval. Returns whether this call only armed the period.
    pub fn arm(&mut self) -> bool {
        if self.started {
            false
        } else {
            self.started = true;
            true
        }
    }

    /// Records one interval. A full period returns its summary and starts the next one.
    pub fn push(&mut self, frame: FrameWaits) -> Option<FrameSummary> {
        let interval = frame.interval.get();
        self.frames = self.frames.saturating_add(1);
        self.sum = self.sum.saturating_add(interval);
        let bin = (interval / BIN_NS).min((BINS as u64) - 1) as usize;
        self.hist[bin] = self.hist[bin].saturating_add(1);
        if interval > OVER_25_NS {
            self.over_25 = self.over_25.saturating_add(1);
            insert_worst(&mut self.worst, &mut self.nworst, frame);
        }
        if interval > OVER_50_NS {
            self.over_50 = self.over_50.saturating_add(1);
        }
        if interval > OVER_100_NS {
            self.over_100 = self.over_100.saturating_add(1);
        }
        if self.sum < PERIOD_NS {
            return None;
        }
        let summary = self.summary();
        *self = Self::open();
        Some(summary)
    }

    pub fn summary(&self) -> FrameSummary {
        let mean = if self.frames == 0 {
            0
        } else {
            self.sum / self.frames
        };
        let low = if self.frames == 0 {
            0
        } else {
            one_percent_low(self.frames, &self.hist)
        };
        FrameSummary {
            frames: self.frames,
            mean_interval: HostNanos::new(mean),
            low_1pct: HostNanos::new(low),
            over_25ms: self.over_25,
            over_50ms: self.over_50,
            over_100ms: self.over_100,
            worst: self.worst,
        }
    }

    const fn open() -> Self {
        let mut period = Self::new();
        period.started = true;
        period
    }
}

/// Upper edge of the bin that covers the start of the slowest 1% of frames.
///
/// `cut` is `(frames + 99) / 100`. Bins are walked from the slowest end, matching
/// `ft_report` in `runtime/perf.c`.
fn one_percent_low(frames: u64, hist: &[u64; BINS]) -> u64 {
    let cut = frames.saturating_add(99) / 100;
    if cut == 0 {
        return 0;
    }
    let mut acc = 0u64;
    let mut bin = BINS;
    while bin > 0 {
        bin -= 1;
        acc = acc.saturating_add(hist[bin]);
        if acc >= cut {
            return (bin as u64 + 1).saturating_mul(BIN_NS);
        }
    }
    0
}

fn slot_interval(slot: Option<FrameWaits>) -> u64 {
    match slot {
        Some(frame) => frame.interval.get(),
        None => 0,
    }
}

/// Slowest first. An equal interval does not displace an earlier frame.
fn insert_worst(worst: &mut [Option<FrameWaits>; WORST_FRAMES], n: &mut usize, frame: FrameWaits) {
    let interval = frame.interval.get();
    if *n == WORST_FRAMES && interval <= slot_interval(worst[WORST_FRAMES - 1]) {
        return;
    }
    let mut index = if *n < WORST_FRAMES {
        *n
    } else {
        WORST_FRAMES - 1
    };
    if *n < WORST_FRAMES {
        *n += 1;
    }
    while index > 0 && slot_interval(worst[index - 1]) < interval {
        worst[index] = worst[index - 1];
        index -= 1;
    }
    worst[index] = Some(frame);
}
