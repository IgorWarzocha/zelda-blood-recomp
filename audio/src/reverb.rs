//! 3D reverb. The mixer calls this for effect kind 5.
//!
//! The record layout matches `runtime/audio_reverb.h` (MacNativeGames and Ryujinx.Audio, MIT).
//! Processing does not touch a device or guest memory.

use crate::audren::VOICE_CHANNELS;
use crate::Error;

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

/// One 3D reverb instance. Delay lines are allocated by [`Reverb3d::create`], which is unimplemented.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reverb3d {
    pub param: Param,
}

impl Reverb3d {
    pub const fn create(param: &Param) -> Result<Self, Error> {
        let _param = param.status;
        Err(Error::Unimplemented)
    }

    pub const fn update(self, param: &Param) -> Result<Self, Error> {
        let _param = (self.param.channels, param.channels);
        Err(Error::Unimplemented)
    }

    pub const fn process(self, frames: i32) -> Result<(), Error> {
        let _frames = (self.param.sample_rate, frames);
        Err(Error::Unimplemented)
    }
}
