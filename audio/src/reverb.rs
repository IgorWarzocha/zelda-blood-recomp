//! 3D reverb. The mixer calls this for effect kind 5.
//!
//! The record layout matches `runtime/audio_reverb.h` (MacNativeGames and Ryujinx.Audio, MIT).
//! Algorithm attribution and permission are in `effects/LICENSE-MIT`.
//! Processing does not touch a device or guest memory.
//! Delay storage is `dasp_ring_buffer`. One-pole damping is a Direct Form I biquad.

use crate::Error;
use crate::audren::VOICE_CHANNELS;

pub(crate) mod delay;
mod network;

pub(crate) fn samples(khz: u32, ms: f32) -> usize {
    (khz as f32 * ms).round_ties_even() as usize
}

pub(crate) fn gain10(x: f32) -> f32 {
    if x >= 0.0 {
        1.0
    } else if x <= -5.3 {
        0.0
    } else {
        10.0_f32.powf(x)
    }
}

/// `Reverb3dParam`. `status` is at byte 72.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Param {
    pub input: [u8; VOICE_CHANNELS],
    pub output: [u8; VOICE_CHANNELS],
    pub channel_max: u16,
    pub channels: u16,
    pub reserved: u32,
    pub sample_rate: u32,
    pub room_hf: f32,
    pub hf_reference: f32,
    pub decay_time: f32,
    pub hf_decay_ratio: f32,
    pub room_gain: f32,
    pub reflections_gain: f32,
    pub reverb_gain: f32,
    pub diffusion: f32,
    pub reflection_delay: f32,
    pub reverb_delay: f32,
    pub density: f32,
    pub dry_gain: f32,
    pub status: u8,
}

const _: () = {
    assert!(std::mem::offset_of!(Param, status) == 72);
};

/// One persistent 3D reverb network, owning its delay storage.
#[derive(Clone, Debug)]
pub struct Reverb3d {
    param: Param,
    state: network::Network,
}

impl Reverb3d {
    pub fn create(param: &Param) -> Result<Self, Error> {
        Ok(Self {
            param: *param,
            state: network::Network::new(param)?,
        })
    }

    pub fn update(&mut self, param: &Param) -> Result<(), Error> {
        if param.sample_rate != self.param.sample_rate {
            return Err(Error::Rejected("reverb3d sample rate requires reset"));
        }
        self.state.update(param)?;
        self.param = *param;
        Ok(())
    }

    /// `output` preserves the reference's additive surround center channel.
    pub fn process(&mut self, input: &[f32; 6], output: &mut [f32; 6]) {
        self.state.process(&self.param, input, output);
    }
}
