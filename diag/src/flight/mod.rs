//! Recent-present ring from `runtime/flight.c`.
//!
//! A record is one present: interval, render-thread waits, and the present's own
//! event counts. Thumbnails are 320 by 180 RGBA supplied by the caller. A trigger
//! keeps [`aftermath`] presents, then snapshots the ring in memory. This module
//! does not write `frames.tsv`, PNGs, or other capture files.

mod recorder;
mod ring;
mod sample;
mod watch;

pub use recorder::Recorder;
pub use sample::{
    AT_FRAME_CAP, DEFAULT_SPIKE, FlightDump, POST_PRESENTS, RingCapacity, SPIKE_ARM_RECORDS,
    SPIKE_GAP, Sample, THUMB_HEIGHT, THUMB_RGBA_BYTES, THUMB_WIDTH, Trigger, aftermath,
};

#[cfg(test)]
mod ring_test;
#[cfg(test)]
mod watch_test;
