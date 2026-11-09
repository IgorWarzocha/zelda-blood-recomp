//! Frame timing and the in-launch A/B knob vocabulary from `runtime/perf.c`.
//!
//! Wait and count discriminants follow `PERF_*` and `PERF_CNT_*` in `runtime/host.h`.
//! The caller supplies intervals and waits. This module does not read a clock or
//! write a log.

mod count;
mod knob;
mod period;
mod timing;
mod wait;

pub use count::{COUNT_KINDS, CountKind, PerfCounts};
pub use knob::{AbBlock, Knob};
pub use period::{
    BIN_NS, BINS, FrameSummary, FrameWaits, OVER_25_NS, OVER_50_NS, OVER_100_NS, PERIOD_NS,
    WORST_FRAMES,
};
pub use timing::{Overlay, Timing};
pub use wait::{WAIT_KINDS, WaitKind};

#[cfg(test)]
mod timing_test;
