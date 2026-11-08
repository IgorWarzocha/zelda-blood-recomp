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
    aftermath, FlightDump, RingCapacity, Sample, Trigger, AT_FRAME_CAP, DEFAULT_SPIKE,
    POST_PRESENTS, SPIKE_ARM_RECORDS, SPIKE_GAP, THUMB_HEIGHT, THUMB_RGBA_BYTES, THUMB_WIDTH,
};

#[cfg(test)]
mod ring_test;
#[cfg(test)]
mod watch_test;
