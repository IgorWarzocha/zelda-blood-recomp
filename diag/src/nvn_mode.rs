//! Scalar NVN2 mode observation from `runtime/nvn_mode_trace.c`.
//!
//! Tokens are opaque caller values and are never dereferenced. Sequence and
//! thread identify observations, not guest or GPU happens-before edges. The
//! stream is capped at [`LIMIT`] events. Recording and sealing are not wired.

use crate::{Error, HostNanos};

pub const LIMIT: u32 = 65_536;
pub const KINDS: usize = 8;

/// `NVN_MODE_*` in `runtime/nvn_mode_trace.h`, excluding the count sentinel.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum Kind {
    Init = 0,
    Finalize = 1,
    Begin = 2,
    End = 3,
    Recording = 4,
    Geometry = 5,
    Prepare = 6,
    Handle = 7,
}

impl Kind {
    pub const ALL: [Self; KINDS] = [
        Self::Init,
        Self::Finalize,
        Self::Begin,
        Self::End,
        Self::Recording,
        Self::Geometry,
        Self::Prepare,
        Self::Handle,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    /// Names emitted by the C trace summary.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Init => "initialize",
            Self::Finalize => "finalize",
            Self::Begin => "begin",
            Self::End => "end",
            Self::Recording => "recording_mode",
            Self::Geometry => "geometry_mode",
            Self::Prepare => "prepare",
            Self::Handle => "handle",
        }
    }
}

/// Opaque command-buffer token.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct CommandBufferToken(u64);

impl CommandBufferToken {
    pub const fn new(token: u64) -> Self {
        Self(token)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Opaque handle token.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct HandleToken(u64);

impl HandleToken {
    pub const fn new(token: u64) -> Self {
        Self(token)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Opaque submit token.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SubmitToken(u64);

impl SubmitToken {
    pub const fn new(token: u64) -> Self {
        Self(token)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One observational event. `elapsed` is host time from the first enabled hook.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Event {
    pub sequence: u64,
    pub kind: Kind,
    pub command_buffer: CommandBufferToken,
    pub handle: HandleToken,
    pub value: u32,
    pub submit: SubmitToken,
    pub thread: u32,
    pub elapsed: HostNanos,
}

/// Inclusive start and exclusive duration, both in host nanoseconds from the first hook.
///
/// `duration == None` stays open. A zero duration is not a window: the C setting
/// `0` means open, so callers pass `None`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Window {
    start: HostNanos,
    duration: Option<HostNanos>,
}

impl Window {
    pub const fn new(start: HostNanos, duration: Option<HostNanos>) -> Option<Self> {
        if let Some(duration) = duration {
            if duration.get() == 0 {
                return None;
            }
        }
        Some(Self { start, duration })
    }

    pub const fn start(self) -> HostNanos {
        self.start
    }

    pub const fn duration(self) -> Option<HostNanos> {
        self.duration
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StreamPhase {
    Open,
    Sealed,
}

/// Observation window. `observe` and `seal` do not store events yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Stream {
    phase: StreamPhase,
    window: Window,
}

impl Stream {
    pub const fn open(window: Window) -> Self {
        Self {
            phase: StreamPhase::Open,
            window,
        }
    }

    pub const fn phase(self) -> StreamPhase {
        self.phase
    }

    pub const fn window(self) -> Window {
        self.window
    }

    pub const fn observe(self, event: Event) -> Result<Self, Error> {
        let _event = (self.phase, self.window, event);
        Err(Error::Unimplemented)
    }

    pub const fn seal(self) -> Result<Self, Error> {
        let _phase = (self.phase, self.window);
        Err(Error::Unimplemented)
    }
}

const _: () = assert!(Kind::ALL.len() == KINDS);
const _: () = assert!(Kind::Handle as usize + 1 == KINDS);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_names_match_the_trace_summary() {
        assert_eq!(Kind::Init.name(), "initialize");
        assert_eq!(Kind::Finalize.name(), "finalize");
        assert_eq!(Kind::Begin.name(), "begin");
        assert_eq!(Kind::End.name(), "end");
        assert_eq!(Kind::Recording.name(), "recording_mode");
        assert_eq!(Kind::Geometry.name(), "geometry_mode");
        assert_eq!(Kind::Prepare.name(), "prepare");
        assert_eq!(Kind::Handle.name(), "handle");
        assert_eq!(Kind::Handle.index(), 7);
    }

    #[test]
    fn zero_duration_is_not_a_window() {
        let start = HostNanos::new(1_000);
        assert!(Window::new(start, Some(HostNanos::new(0))).is_none());
        let open = Window::new(start, None).unwrap();
        assert!(open.duration().is_none());
        let bounded = Window::new(start, Some(HostNanos::new(5))).unwrap();
        assert_eq!(bounded.duration().unwrap().get(), 5);
    }
}
