//! SDL audio subsystem for playback and capture.
//!
//! The process main thread calls [`Host::init`] once, before guest, IPC, and render threads.
//! Initialization opens no device. Streams own their devices. Enumeration ids have to survive
//! for the process lifetime, so the subsystem reference is not shut down per stream.

use crate::Error;

/// Whether the process has initialized SDL audio.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum HostPhase {
    Uninitialized,
    /// `SDL_InitSubSystem` succeeded. Read-only after that.
    Ready,
    /// Initialization was attempted and SDL refused. Later calls do not retry.
    Failed,
}

/// Process-wide SDL audio owner. Individual playback and capture streams are not this value.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Host {
    pub phase: HostPhase,
}

impl Host {
    pub const fn uninitialized() -> Self {
        Self {
            phase: HostPhase::Uninitialized,
        }
    }

    pub const fn phase(self) -> HostPhase {
        self.phase
    }

    pub const fn ready(self) -> bool {
        matches!(self.phase, HostPhase::Ready)
    }

    pub const fn init(self) -> Result<Self, Error> {
        match self.phase {
            HostPhase::Uninitialized | HostPhase::Ready | HostPhase::Failed => {
                Err(Error::Unimplemented)
            }
        }
    }
}
