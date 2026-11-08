//! SDL audio subsystem for playback and capture.
//!
//! The process main thread calls [`Host::init`] once, before guest, IPC, and render threads.
//! Initialization opens no device. Streams own their devices. Enumeration ids have to survive
//! for the process lifetime, so the subsystem reference is not shut down per stream.

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};

use sdl3_sys::error::SDL_GetError;
use sdl3_sys::init::{SDL_InitSubSystem, SDL_INIT_AUDIO};

use crate::Error;

static READY: AtomicBool = AtomicBool::new(false);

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

    /// Process-wide result of the one successful [`Self::init`]. Device open reads this.
    pub fn subsystem_ready() -> bool {
        READY.load(Ordering::Acquire)
    }

    /// `audio_host_init`. A failed attempt stays [`HostPhase::Failed`] and is not retried.
    pub fn init(self) -> Result<Self, Error> {
        match self.phase {
            HostPhase::Ready | HostPhase::Failed => Ok(self),
            HostPhase::Uninitialized => {
                // Safety: SDL audio init is process-wide and must run on the main thread,
                // once, before guest and render threads. The subsystem is not shut down.
                let ok = unsafe { SDL_InitSubSystem(SDL_INIT_AUDIO) };
                if ok {
                    READY.store(true, Ordering::Release);
                    Ok(Self {
                        phase: HostPhase::Ready,
                    })
                } else {
                    eprintln!("audio: host audio initialization failed: {}", sdl_error());
                    Ok(Self {
                        phase: HostPhase::Failed,
                    })
                }
            }
        }
    }
}

pub(crate) fn sdl_error() -> String {
    // Safety: SDL_GetError returns a thread-local C string owned by SDL.
    let ptr = SDL_GetError();
    if ptr.is_null() {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}
