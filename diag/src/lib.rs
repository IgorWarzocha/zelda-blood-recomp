//! Diagnostics and capture.
//!
//! [`perf`] owns frame timing and the A/B knob vocabulary. [`flight`] owns the
//! recent-present ring. [`dump`] owns a selected-frame GPU dump. [`crumbs`] owns
//! device-loss marker codes. [`renderdoc`] owns RenderDoc frame brackets.
//! [`nvn_mode`] owns the NVN2 mode observation stream.
//!
//! Frame timing, the flight ring, and breadcrumbs record the events they are
//! given. Dumps, RenderDoc brackets, and NVN2 mode observation still return
//! [`Error::Unimplemented`]. These types do not replay guest work, submit GPU
//! commands, or write capture files.

#![forbid(unsafe_code)]

pub mod crumbs;
pub mod dump;
pub mod flight;
pub mod nvn_mode;
pub mod perf;
pub mod renderdoc;

use std::fmt;

/// A diagnostic effect that did not complete.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// Dump, RenderDoc, or NVN2 mode observation is not wired.
    Unimplemented,
    /// Breadcrumbs have no marker buffer yet.
    Unarmed,
    /// A thumbnail buffer is not [`flight::THUMB_RGBA_BYTES`].
    ThumbnailSize,
    /// The ring does not hold a thumbnail for that present.
    ThumbnailMissing,
    /// The at-frame list already holds [`flight::AT_FRAME_CAP`] presents.
    AtListFull,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unimplemented => f.write_str("diagnostics are not wired"),
            Self::Unarmed => f.write_str("gpu breadcrumbs are not armed"),
            Self::ThumbnailSize => f.write_str("flight thumbnail is not 320 by 180 rgba"),
            Self::ThumbnailMissing => f.write_str("flight ring has no thumbnail for that present"),
            Self::AtListFull => f.write_str("flight at-frame list holds 16 presents"),
        }
    }
}

impl std::error::Error for Error {}

/// Ordinal of a presented frame. Not a guest address or a world-clock time.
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

/// Host monotonic time in nanoseconds.
///
/// Flight records in the C runtime store some intervals in microseconds. This
/// type stays in nanoseconds so those units cannot be mixed here.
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
