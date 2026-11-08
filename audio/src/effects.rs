//! Delay, standard reverb, compressor, buffer-mix, and biquad effect records.
//!
//! Layouts follow Ryujinx.Audio (MIT), as checked in `runtime/audio_effects.h`.
//! The mixer owns aux, limiter, capture, and 3D reverb beside these records.
//! Nothing here reads guest memory or a device.

use crate::audren::{EffectKind, MIX_BUSES, VOICE_CHANNELS};
use crate::Error;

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

/// Delay, standard reverb, or compressor state. Kinds 3, 4, and 9.
///
/// Biquad, buffer mix, aux, limiter, and capture stay on the mixer. 3D reverb is [`crate::Reverb3d`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct EffectDsp {
    kind: EffectKind,
    revision: u32,
    channels: u16,
}

impl EffectDsp {
    pub const fn delay(param: &DelayParam, revision: u32) -> Result<Self, Error> {
        let _kept = (param.channels, param.sample_rate, param.status, revision);
        Err(Error::Unimplemented)
    }

    pub const fn reverb(param: &ReverbParam, revision: u32) -> Result<Self, Error> {
        let _kept = (param.channels, param.sample_rate, param.status, revision);
        Err(Error::Unimplemented)
    }

    pub const fn compressor(param: &CompressorParam, revision: u32) -> Result<Self, Error> {
        let _kept = (param.channels, param.sample_rate, param.status, revision);
        Err(Error::Unimplemented)
    }

    pub const fn kind(self) -> EffectKind {
        self.kind
    }

    pub const fn revision(self) -> u32 {
        self.revision
    }

    pub const fn channels(self) -> u16 {
        self.channels
    }

    pub const fn update_delay(self, param: &DelayParam) -> Result<Self, Error> {
        let _kept = (self.kind, self.channels, param.channels);
        Err(Error::Unimplemented)
    }

    pub const fn update_reverb(self, param: &ReverbParam) -> Result<Self, Error> {
        let _kept = (self.kind, self.channels, param.channels);
        Err(Error::Unimplemented)
    }

    pub const fn update_compressor(self, param: &CompressorParam) -> Result<Self, Error> {
        let _kept = (self.kind, self.channels, param.channels);
        Err(Error::Unimplemented)
    }

    pub const fn process(self, frames: i32) -> Result<(), Error> {
        let _frames = (self.kind, frames);
        Err(Error::Unimplemented)
    }

    pub const fn statistics(self, bytes: u32) -> Result<(), Error> {
        let _bytes = (self.kind, bytes);
        Err(Error::Unimplemented)
    }
}
