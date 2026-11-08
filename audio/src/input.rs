//! Microphone capture for the Switch 2 device manager and sysmix IPC.
//!
//! Discovery does not open a device. Open creates a paused stream. Attach starts it,
//! detach stops it, and the last close destroys it. At most [`MAX_INPUTS`] captures exist.
//! The capture thread and the SDL stream are unimplemented.

use crate::Error;

pub const MAX_INPUTS: usize = 16;
pub const READ_OFFSET: usize = 0x44;
pub const WRITE_OFFSET: usize = 0x1004;
pub const PAYLOAD_OFFSET: usize = 0x1040;

/// Horizon audio result: module 153, with the detail in bits 9 and above.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ResultCode(u32);

impl ResultCode {
    pub const fn new(detail: u32) -> Self {
        Self(153 | (detail << 9))
    }

    pub const BAD_ARGUMENT: Self = Self::new(900);
    pub const FAILED: Self = Self::new(2);
    pub const UNSUPPORTED: Self = Self::new(513);
    pub const NOT_FOUND: Self = Self::new(1);

    pub const fn value(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CapturePhase {
    Closed,
    Paused,
    Recording,
    Faulted,
}

/// One capture stream. The shared-memory region and the SDL device stay outside this value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Capture {
    pub id: u32,
    pub device: u32,
    pub format: u32,
    pub channels: u32,
    pub rate: u32,
    pub gain: f32,
    pub phase: CapturePhase,
}

impl Capture {
    pub const fn closed(id: u32) -> Self {
        Self {
            id,
            device: 0,
            format: 0,
            channels: 0,
            rate: 0,
            gain: 1.0,
            phase: CapturePhase::Closed,
        }
    }

    pub const fn open(
        self,
        device: u32,
        format: u32,
        channels: u32,
        rate: u32,
    ) -> Result<Self, Error> {
        let _request = (self.phase, device, format, channels, rate);
        Err(Error::Unimplemented)
    }

    pub const fn attach(self) -> Result<Self, Error> {
        match self.phase {
            CapturePhase::Closed
            | CapturePhase::Paused
            | CapturePhase::Recording
            | CapturePhase::Faulted => Err(Error::Unimplemented),
        }
    }

    pub const fn detach(self) -> Result<Self, Error> {
        match self.phase {
            CapturePhase::Closed
            | CapturePhase::Paused
            | CapturePhase::Recording
            | CapturePhase::Faulted => Err(Error::Unimplemented),
        }
    }
}

/// The capture table. `next_id` starts at 1, matching the C registry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Registry {
    pub captures: [Option<Capture>; MAX_INPUTS],
    pub next_id: u32,
}

impl Registry {
    pub const fn new() -> Self {
        Self {
            captures: [None; MAX_INPUTS],
            next_id: 1,
        }
    }

    pub const fn device_manager(self) -> Result<(), Error> {
        let _registry = self.next_id;
        Err(Error::Unimplemented)
    }

    pub const fn sound_mixer(self) -> Result<(), Error> {
        let _registry = self.next_id;
        Err(Error::Unimplemented)
    }
}
