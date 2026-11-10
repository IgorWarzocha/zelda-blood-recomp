//! Present counters the script and the mouse camera read.
//!
//! The presenter publishes them. Before the first present, ticks stay at 0 and
//! the world clock stays at `-1`.

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

static FRAMES: AtomicU64 = AtomicU64::new(0);
static TICKS: AtomicU64 = AtomicU64::new(0);
static WORLD_US: AtomicI64 = AtomicI64::new(-1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Present {
    pub frames: u64,
    pub ticks: u64,
    pub world_us: i64,
}

pub fn now() -> Present {
    Present {
        frames: FRAMES.load(Ordering::Relaxed),
        ticks: TICKS.load(Ordering::Relaxed),
        world_us: WORLD_US.load(Ordering::Relaxed),
    }
}

pub fn set(frames: u64, ticks: u64, world_us: i64) {
    FRAMES.store(frames, Ordering::Relaxed);
    TICKS.store(ticks, Ordering::Relaxed);
    WORLD_US.store(world_us, Ordering::Relaxed);
}

pub fn set_frame(frames: u64) {
    FRAMES.store(frames, Ordering::Relaxed);
}

pub fn monotonic_ns() -> u64 {
    static BASE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    BASE.get_or_init(std::time::Instant::now)
        .elapsed()
        .as_nanos() as u64
}
