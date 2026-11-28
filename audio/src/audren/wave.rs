//! Channel, biquad, wave-buffer, and sample-format records.

use super::MIX_BUSES;

/// Voice channel resource. 0x70 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChannelIn {
    pub id: u32,
    pub mix: [f32; MIX_BUSES],
    pub in_use: u8,
    pub pad: [u8; 11],
}

/// Q14 biquad used by revision 14 and earlier.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Biquad {
    pub enable: u8,
    pub pad: u8,
    pub numerator: [i16; 3],
    pub denominator: [i16; 2],
}

/// Float biquad used by REV15. 0x18 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BiquadFloat {
    pub enable: u8,
    pub pad: [u8; 3],
    pub numerator: [f32; 3],
    pub denominator: [f32; 2],
}

/// One queued wave buffer. 0x38 bytes. Empty buffers are consumed as soon as they are reached.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct WaveBuffer {
    pub address: u64,
    pub size: u64,
    pub start: i32,
    pub end: i32,
    pub looped: u8,
    pub end_of_stream: u8,
    pub sent: u8,
    pub pad: u8,
    pub loop_count: i32,
    pub context_address: u64,
    pub context_size: u64,
    pub loop_start: i32,
    pub loop_end: i32,
}

impl WaveBuffer {
    pub const fn is_empty(self) -> bool {
        self.address == 0 || self.size == 0 || self.end <= self.start
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PlayState {
    Started = 0,
    Stopped = 1,
    Paused = 2,
}

impl PlayState {
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Started),
            1 => Some(Self::Stopped),
            2 => Some(Self::Paused),
            _ => None,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SampleFormat {
    Invalid = 0,
    Pcm8 = 1,
    Pcm16 = 2,
    Pcm24 = 3,
    Pcm32 = 4,
    PcmF32 = 5,
    Adpcm = 6,
}

impl SampleFormat {
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Invalid),
            1 => Some(Self::Pcm8),
            2 => Some(Self::Pcm16),
            3 => Some(Self::Pcm24),
            4 => Some(Self::Pcm32),
            5 => Some(Self::PcmF32),
            6 => Some(Self::Adpcm),
            _ => None,
        }
    }
}

// Wire layout from runtime/audren.h.
const _: () = {
    assert!(std::mem::size_of::<ChannelIn>() == 0x70);
    assert!(std::mem::size_of::<BiquadFloat>() == 0x18);
    assert!(std::mem::size_of::<WaveBuffer>() == 0x38);
};
