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

pub use count::{CountKind, PerfCounts, COUNT_KINDS};
pub use knob::{AbBlock, Knob};
pub use period::{
    FrameSummary, FrameWaits, BINS, BIN_NS, OVER_100_NS, OVER_25_NS, OVER_50_NS, PERIOD_NS,
    WORST_FRAMES,
};
pub use timing::{Overlay, Timing};
pub use wait::{WaitKind, WAIT_KINDS};

#[cfg(test)]
mod timing_test;
