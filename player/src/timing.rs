//! Frame-time period tracking, waits, and overlay mode (folded from the retired `diag` crate).

pub const WAIT_KINDS: usize = 2;
pub const WORST_FRAMES: usize = 5;
pub const BIN_NS: u64 = 250_000;
pub const BINS: usize = 1024;
pub const OVER_25_NS: u64 = 25_000_000;
pub const OVER_50_NS: u64 = 50_000_000;
pub const OVER_100_NS: u64 = 100_000_000;
pub const PERIOD_NS: u64 = 60_000_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PresentFrame(u64);

impl PresentFrame {
    pub const fn new(ordinal: u64) -> Self {
        Self(ordinal)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HostNanos(u64);

impl HostNanos {
    pub const fn new(ns: u64) -> Self {
        Self(ns)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum WaitKind {
    Pace = 0,
    Fence = 1,
}

impl WaitKind {
    pub const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Overlay {
    Off,
    Fps,
    Full,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FrameWaits {
    pub frame: PresentFrame,
    pub interval: HostNanos,
    pub waits: [HostNanos; WAIT_KINDS],
    pub replay: HostNanos,
}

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

#[derive(Clone, Debug)]
struct Period {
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
    const fn new() -> Self {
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

    fn arm(&mut self) -> bool {
        if self.started {
            false
        } else {
            self.started = true;
            true
        }
    }

    fn push(&mut self, frame: FrameWaits) -> Option<FrameSummary> {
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

    fn summary(&self) -> FrameSummary {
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

#[derive(Clone, Debug)]
pub struct Timing {
    overlay: Overlay,
    open_waits: [HostNanos; WAIT_KINDS],
    period: Period,
    closed: Option<FrameSummary>,
}

impl Timing {
    pub const fn new(overlay: Overlay) -> Self {
        Self {
            overlay,
            open_waits: [HostNanos::new(0); WAIT_KINDS],
            period: Period::new(),
            closed: None,
        }
    }

    pub const fn overlay(&self) -> Overlay {
        self.overlay
    }

    pub fn set_overlay(&mut self, overlay: Overlay) {
        self.overlay = overlay;
    }

    pub fn note_present(&mut self, sample: FrameWaits) {
        if self.period.arm() {
            self.open_waits = [HostNanos::new(0); WAIT_KINDS];
            return;
        }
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
        let recorded = FrameWaits { waits, ..sample };
        if let Some(closed) = self.period.push(recorded) {
            self.closed = Some(closed);
        }
    }

    pub fn summary(&self) -> FrameSummary {
        self.period.summary()
    }

    pub const fn closed_summary(&self) -> Option<FrameSummary> {
        self.closed
    }
}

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
