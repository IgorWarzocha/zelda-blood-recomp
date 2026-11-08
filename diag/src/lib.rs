//! Diagnostics and capture.
//!
//! [`perf`] owns frame timing and the A/B knob vocabulary. [`flight`] owns the
//! recent-present ring. [`dump`] owns a selected-frame GPU dump. [`crumbs`] owns
//! device-loss marker codes. [`renderdoc`] owns RenderDoc frame brackets.
//! [`nvn_mode`] owns the NVN2 mode observation stream.
//!
//! These types do not replay guest work or submit GPU commands. Effects return
//! [`Error::Unimplemented`].

#![forbid(unsafe_code)]

pub mod crumbs;
pub mod dump;
pub mod flight;
pub mod nvn_mode;
pub mod perf;
pub mod renderdoc;

use std::fmt;

/// A diagnostic effect this scaffold does not perform yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unimplemented,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unimplemented => f.write_str("diagnostics are not wired"),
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
