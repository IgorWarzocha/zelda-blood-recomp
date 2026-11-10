//! Hardware Opus decoder (`nn::codec`), backed by libopus.
//!
//! The guest work buffer is reserved and unused. `&mut self` is the registry lock:
//! initialize, finalize, and decode do not run a second decoder in parallel.
//! libopus selects the host CPU path.

#![allow(unsafe_code)]

use crate::Error;
use crate::opus_lib;

pub const WORK_SIZE: u32 = 0x9000;
pub const INVALID_ARGUMENT: u32 = 0x1_fcd1;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Phase {
    Live,
}

/// One guest `HardwareOpusDecoderType`.
#[derive(Debug)]
pub struct OpusDecoder {
    pub guest: u64,
    pub rate: i32,
    pub channels: i32,
    pub phase: Phase,
    raw: *mut std::ffi::c_void,
}

// SAFETY: the decoder owns this libopus allocation. Moving it to another thread is
// supported by libopus; all access requires &mut Registry or an external lock.
unsafe impl Send for OpusDecoder {}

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
#[derive(Debug)]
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

    pub fn format(&self, guest: u64) -> Result<(i32, i32), Error> {
        let decoder = self.decoder(guest, "nn::codec: unknown Opus decoder")?;
        Ok((decoder.rate, decoder.channels))
    }

    pub fn initialize(
        &mut self,
        guest: u64,
        rate: i32,
        channels: i32,
        work_bytes: u64,
    ) -> Result<(), Error> {
        if guest == 0 || !accepted_format(rate, channels) || work_bytes < u64::from(WORK_SIZE) {
            return Err(Error::InvalidArgument);
        }
        let fresh = opus_lib::create(rate, channels)?;
        if let Some(found) = self
            .decoders
            .iter_mut()
            .find(|decoder| decoder.guest == guest)
        {
            opus_lib::destroy(std::mem::replace(&mut found.raw, fresh));
            found.rate = rate;
            found.channels = channels;
            return Ok(());
        }
        self.decoders.push(OpusDecoder {
            guest,
            rate,
            channels,
            phase: Phase::Live,
            raw: fresh,
        });
        Ok(())
    }

    pub fn finalize(&mut self, guest: u64) -> Result<(), Error> {
        let Some(index) = self
            .decoders
            .iter()
            .position(|decoder| decoder.guest == guest)
        else {
            return Err(Error::Rejected(
                "nn::codec::FinalizeHardwareOpusDecoder: unknown decoder",
            ));
        };
        self.decoders.remove(index);
        Ok(())
    }

    pub fn reset(&mut self, guest: u64) -> Result<(), Error> {
        let raw = self.raw(guest, "nn::codec::ResetHardwareOpusDecoder")?;
        opus_lib::reset(raw)
    }

    /// Nintendo frame: 8-byte big-endian header, then the Opus packet.
    /// Returns `(consumed_bytes, samples_per_channel)`.
    pub fn decode_interleaved(
        &mut self,
        guest: u64,
        input: &[u8],
        pcm: &mut [i16],
    ) -> Result<(u64, i32), Error> {
        if input.len() < 8 {
            return Err(Error::InvalidArgument);
        }
        let payload = u32::from_be_bytes([input[0], input[1], input[2], input[3]]);
        if u64::from(payload) > input.len() as u64 - 8 || payload > i32::MAX as u32 {
            return Err(Error::InvalidArgument);
        }
        let end = 8 + payload as usize;
        let frames = self.decode_packet(guest, &input[8..end], pcm)?;
        Ok((8 + u64::from(payload), frames))
    }

    fn decode_packet(&mut self, guest: u64, packet: &[u8], pcm: &mut [i16]) -> Result<i32, Error> {
        let (raw, channels) = {
            let decoder = self.decoder(guest, "nn::codec::DecodeOpusInterleavedWithHardware")?;
            (decoder.raw, decoder.channels as usize)
        };
        if channels == 0 || pcm.len() / channels > i32::MAX as usize {
            return Err(Error::InvalidArgument);
        }
        opus_lib::decode(raw, packet, pcm, (pcm.len() / channels) as i32)
    }

    fn raw(&self, guest: u64, function: &'static str) -> Result<*mut std::ffi::c_void, Error> {
        Ok(self.decoder(guest, function)?.raw)
    }

    fn decoder(&self, guest: u64, function: &'static str) -> Result<&OpusDecoder, Error> {
        self.decoders
            .iter()
            .find(|decoder| decoder.guest == guest)
            .ok_or(Error::Rejected(function))
    }
}

impl Drop for OpusDecoder {
    fn drop(&mut self) {
        opus_lib::destroy(self.raw);
        self.raw = std::ptr::null_mut();
    }
}
