//! Hardware Opus decoder (`nn::codec`), backed by libopus in the C runtime.
//!
//! The guest work buffer is reserved and unused. The registry lock is taken before a
//! decoder lock. Finalize waits for a decode in flight. No libopus call is made here.

use crate::Error;

pub const WORK_SIZE: u32 = 0x9000;
pub const INVALID_ARGUMENT: u32 = 0x1_fcd1;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Phase {
    Live,
}

/// One guest `HardwareOpusDecoderType`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct OpusDecoder {
    pub guest: u64,
    pub rate: i32,
    pub channels: i32,
    pub phase: Phase,
}

pub const fn accepted_format(rate: i32, channels: i32) -> bool {
    matches!(rate, 48000 | 24000 | 16000 | 12000 | 8000) && matches!(channels, 1 | 2)
}

/// Bytes the game is told to reserve. Zero when the rate or channel count is rejected.
pub const fn work_buffer_size(rate: i32, channels: i32) -> u32 {
    if accepted_format(rate, channels) {
        WORK_SIZE
    } else {
        0
    }
}

/// Decoders registered by guest object address.
///
/// The list is empty until [`Registry::initialize`] is implemented. Lock order is this
/// registry, then the decoder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Registry {
    decoders: Vec<OpusDecoder>,
}

impl Registry {
    pub fn new() -> Self {
        Self {
            decoders: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.decoders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.decoders.is_empty()
    }

    pub fn initialize(
        &mut self,
        guest: u64,
        rate: i32,
        channels: i32,
        work_bytes: u64,
    ) -> Result<(), Error> {
        let _args = (guest, rate, channels, work_bytes, self.decoders.len());
        Err(Error::Unimplemented)
    }

    pub fn finalize(&mut self, guest: u64) -> Result<(), Error> {
        let _guest = (guest, self.decoders.len());
        Err(Error::Unimplemented)
    }

    pub fn decode(&self, guest: u64, packet_bytes: usize) -> Result<usize, Error> {
        let _packet = (guest, packet_bytes, self.decoders.len());
        Err(Error::Unimplemented)
    }
}
