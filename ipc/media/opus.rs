//! Hardware Opus replies from `runtime/ov_media.c`.
//!
//! Validation and the result code match the C override. Sample bytes come from
//! the host decoder the caller already ran: this module does not link libopus.

use crate::{Error, ResultCode};

pub const WORK_SIZE: u64 = 0x9000;
pub const INVALID: ResultCode = ResultCode(0x1fcd1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Decoder {
    guest: u64,
    rate: i32,
    channels: i32,
}

pub struct Opus {
    decoders: Vec<Decoder>,
}

impl Opus {
    pub fn install() -> Self {
        Self {
            decoders: Vec::new(),
        }
    }

    pub fn work_size(rate: i32, channels: i32) -> u64 {
        if valid(rate, channels) { WORK_SIZE } else { 0 }
    }

    pub fn initialize(&mut self, guest: u64, rate: i32, channels: i32, size: u64) -> ResultCode {
        if guest == 0 || !valid(rate, channels) || size < WORK_SIZE {
            return INVALID;
        }
        if let Some(found) = self
            .decoders
            .iter_mut()
            .find(|decoder| decoder.guest == guest)
        {
            found.rate = rate;
            found.channels = channels;
        } else {
            self.decoders.push(Decoder {
                guest,
                rate,
                channels,
            });
        }
        ResultCode::OK
    }

    pub fn finalize(&mut self, guest: u64) -> Result<(), Error> {
        let Some(index) = self
            .decoders
            .iter()
            .position(|decoder| decoder.guest == guest)
        else {
            return Err(Error::Fatal(
                "nn::codec::FinalizeHardwareOpusDecoder: unknown decoder",
            ));
        };
        self.decoders.remove(index);
        Ok(())
    }

    pub fn sample_rate(&self, guest: u64) -> Result<i32, Error> {
        Ok(self.get(guest, "GetHardwareOpusDecoderSampleRate")?.rate)
    }

    pub fn channel_count(&self, guest: u64) -> Result<i32, Error> {
        Ok(self
            .get(guest, "GetHardwareOpusDecoderChannelCount")?
            .channels)
    }

    /// Reset succeeds when the decoder exists. libopus `OPUS_RESET_STATE` is that path.
    pub fn reset(&self, guest: u64) -> Result<ResultCode, Error> {
        self.get(guest, "ResetHardwareOpusDecoder")?;
        Ok(ResultCode::OK)
    }

    fn get(&self, guest: u64, function: &'static str) -> Result<&Decoder, Error> {
        self.decoders
            .iter()
            .find(|decoder| decoder.guest == guest)
            .ok_or(Error::Fatal(function))
    }
}

pub struct Prepared<'a> {
    pub packet: &'a [u8],
    pub payload_len: u32,
    pub capacity_frames: i32,
}

pub enum DecodeError {
    /// Guest result `CODEC_R_INVALID`.
    Invalid,
    /// Unknown decoder. The C override stops the process.
    Unknown,
}

/// Header checks from `DecodeOpusInterleavedWithHardware`, before `opus_decode`.
pub fn begin_decode<'a>(
    opus: &Opus,
    guest: u64,
    input: Option<&'a [u8]>,
    out_present: bool,
    consumed_present: bool,
    samples_present: bool,
    out_size: u64,
) -> Result<Prepared<'a>, DecodeError> {
    let Some(input) = input else {
        return Err(DecodeError::Invalid);
    };
    if !consumed_present || !samples_present || !out_present || input.len() < 8 {
        return Err(DecodeError::Invalid);
    }
    let payload = u32::from_be_bytes([input[0], input[1], input[2], input[3]]);
    if u64::from(payload) > input.len() as u64 - 8 || payload > i32::MAX as u32 {
        return Err(DecodeError::Invalid);
    }
    let Some(decoder) = opus.decoders.iter().find(|decoder| decoder.guest == guest) else {
        return Err(DecodeError::Unknown);
    };
    let capacity = out_size / (2 * decoder.channels as u64);
    if capacity > i32::MAX as u64 {
        return Err(DecodeError::Invalid);
    }
    let end = 8 + payload as usize;
    Ok(Prepared {
        packet: &input[8..end],
        payload_len: payload,
        capacity_frames: capacity as i32,
    })
}

/// Maps `opus_decode`'s return onto the C result. `got < 0` is invalid.
pub fn finish_decode(payload_len: u32, got: i32) -> Result<(u64, i32), ResultCode> {
    if got < 0 {
        Err(INVALID)
    } else {
        Ok((8 + u64::from(payload_len), got))
    }
}

fn valid(rate: i32, channels: i32) -> bool {
    matches!(rate, 48000 | 24000 | 16000 | 12000 | 8000) && matches!(channels, 1 | 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_size_and_invalid_initialize() {
        assert_eq!(Opus::work_size(48000, 2), WORK_SIZE);
        assert_eq!(Opus::work_size(44100, 2), 0);
        let mut opus = Opus::install();
        assert_eq!(opus.initialize(0, 48000, 2, WORK_SIZE), INVALID);
        assert_eq!(opus.initialize(1, 48000, 2, WORK_SIZE - 1), INVALID);
        assert_eq!(opus.initialize(1, 48000, 2, WORK_SIZE), ResultCode::OK);
        assert!(opus.finalize(2).is_err());
        assert_eq!(finish_decode(4, -1), Err(INVALID));
    }
}
