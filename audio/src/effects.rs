//! Owned delay, standard reverb and compressor DSP, plus effect wire records.
//!
//! Layouts follow Ryujinx.Audio (MIT), as checked in `runtime/audio_effects.h`.
//! DSP is adapted from Ryujinx.Audio/MacNativeGames; see `effects/LICENSE-MIT`.
//! The mixer owns aux, limiter, capture, and 3D reverb beside these effects.
//! DSP processing does not read guest memory or a device.

use crate::Error;
use crate::audren::{EffectKind, MIX_BUSES, VOICE_CHANNELS};

mod compressor;
mod delay;
pub(crate) mod lifecycle;
mod line;
pub(crate) mod mix;
mod standard;

/// `status` is at byte 52.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct DelayParam {
    pub input: [u8; VOICE_CHANNELS],
    pub output: [u8; VOICE_CHANNELS],
    pub channel_max: u16,
    pub channels: u16,
    pub delay_max: u32,
    pub delay: u32,
    pub sample_rate: u32,
    pub in_gain: u32,
    pub feedback: u32,
    pub out_gain: u32,
    pub dry_gain: u32,
    pub spread: u32,
    pub lowpass: u32,
    pub status: u8,
}

/// `status` is at byte 64.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ReverbParam {
    pub input: [u8; VOICE_CHANNELS],
    pub output: [u8; VOICE_CHANNELS],
    pub channel_max: u16,
    pub channels: u16,
    pub sample_rate: i32,
    pub early_mode: i32,
    pub early_gain: i32,
    pub pre_delay: i32,
    pub late_mode: i32,
    pub late_gain: i32,
    pub decay: i32,
    pub hf_decay: i32,
    pub coloration: i32,
    pub reverb_gain: i32,
    pub out_gain: i32,
    pub dry_gain: i32,
    pub status: u8,
}

/// `status` is at byte 52.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompressorParam {
    pub input: [u8; VOICE_CHANNELS],
    pub output: [u8; VOICE_CHANNELS],
    pub channel_max: u16,
    pub channels: u16,
    pub sample_rate: i32,
    pub threshold: f32,
    pub ratio: f32,
    pub attack_time: i32,
    pub release_time: i32,
    pub input_gain: f32,
    pub attack: f32,
    pub release: f32,
    pub output_gain: f32,
    pub status: u8,
    pub makeup: u8,
    pub statistics: u8,
    pub reset_statistics: u8,
}

/// 148 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BufferMixParam {
    pub input: [u8; MIX_BUSES],
    pub output: [u8; MIX_BUSES],
    pub volume: [f32; MIX_BUSES],
    pub count: u32,
}

/// Q14 biquad effect. 24 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct BiquadV1 {
    pub input: [u8; VOICE_CHANNELS],
    pub output: [u8; VOICE_CHANNELS],
    pub numerator: [i16; 3],
    pub denominator: [i16; 2],
    pub channels: u8,
    pub status: u8,
}

/// Float biquad effect, REV15. 40 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiquadV2 {
    pub input: [u8; VOICE_CHANNELS],
    pub output: [u8; VOICE_CHANNELS],
    pub padding: u32,
    pub numerator: [f32; 3],
    pub denominator: [f32; 2],
    pub channels: u8,
    pub status: u8,
    pub reserved: u16,
}

const _: () = {
    use std::mem::{offset_of, size_of};

    assert!(offset_of!(DelayParam, status) == 52);
    assert!(offset_of!(ReverbParam, status) == 64);
    assert!(offset_of!(CompressorParam, status) == 52);
    assert!(size_of::<BufferMixParam>() == 148);
    assert!(size_of::<BiquadV1>() == 24);
    assert!(size_of::<BiquadV2>() == 40);
};

/// Persistent, owned delay lines and dynamics history. Dropping releases all storage.
#[derive(Clone, Debug)]
pub struct EffectDsp {
    revision: u32,
    state: State,
}

#[derive(Clone, Debug)]
enum State {
    Delay(delay::Delay),
    Reverb(standard::Reverb),
    Compressor(compressor::Compressor),
}

impl EffectDsp {
    pub fn delay(param: &DelayParam, revision: u32) -> Result<Self, Error> {
        Ok(Self {
            revision,
            state: State::Delay(delay::Delay::new(*param)?),
        })
    }
    pub fn reverb(param: &ReverbParam, revision: u32) -> Result<Self, Error> {
        Ok(Self {
            revision,
            state: State::Reverb(standard::Reverb::new(*param, revision)?),
        })
    }
    pub fn compressor(param: &CompressorParam, revision: u32) -> Result<Self, Error> {
        Ok(Self {
            revision,
            state: State::Compressor(compressor::Compressor::new(*param)?),
        })
    }
    pub fn kind(&self) -> EffectKind {
        match self.state {
            State::Delay(_) => EffectKind::Delay,
            State::Reverb(_) => EffectKind::Reverb,
            State::Compressor(_) => EffectKind::Compressor,
        }
    }
    pub const fn revision(&self) -> u32 {
        self.revision
    }
    pub fn channels(&self) -> u16 {
        match &self.state {
            State::Delay(s) => s.param.channels,
            State::Reverb(s) => s.param.channels,
            State::Compressor(s) => s.param.channels,
        }
    }
    pub fn update_delay(&mut self, param: &DelayParam) -> Result<(), Error> {
        match &mut self.state {
            State::Delay(s) => s.update(*param),
            _ => Err(Error::Rejected("delay state kind")),
        }
    }
    pub fn update_reverb(&mut self, param: &ReverbParam) -> Result<(), Error> {
        match &mut self.state {
            State::Reverb(s) => s.update(*param),
            _ => Err(Error::Rejected("reverb state kind")),
        }
    }
    pub fn update_compressor(&mut self, param: &CompressorParam) -> Result<(), Error> {
        match &mut self.state {
            State::Compressor(s) => s.update(*param),
            _ => Err(Error::Rejected("compressor state kind")),
        }
    }
    pub fn process(&mut self, input: &[f32; 6]) -> [f32; 6] {
        match &mut self.state {
            State::Delay(s) => s.process(input),
            State::Reverb(s) => s.process(input),
            State::Compressor(s) => s.process(input),
        }
    }
    pub fn begin_frame(&mut self) {
        if let State::Compressor(s) = &mut self.state {
            s.begin_frame();
        }
    }
    pub fn statistics(&self, output: &mut [u8]) {
        if let State::Compressor(s) = &self.state {
            s.statistics(output);
        }
    }
}

fn channel_ok(n: u16, max: u16) -> bool {
    matches!(n, 1 | 2 | 4 | 6) && max >= n
}
