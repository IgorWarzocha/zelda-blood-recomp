//! Mix, sink, and effect wire records.

use super::{MIX_BUSES, VOICE_CHANNELS};

/// Mix input record. 0x930 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MixIn {
    pub volume: f32,
    pub sample_rate: u32,
    pub buffer_count: i32,
    pub in_use: u8,
    pub dirty: u8,
    pub pad0: [u8; 2],
    pub mix_id: i32,
    pub effect_count: u32,
    pub node_id: u32,
    pub pad1: [u32; 2],
    pub mix: [[f32; MIX_BUSES]; MIX_BUSES],
    pub dest_mix_id: i32,
    pub dest_splitter_id: u32,
    pub pad2: u32,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SinkKind {
    Invalid = 0,
    Device = 1,
    Circular = 2,
}

impl SinkKind {
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Invalid),
            1 => Some(Self::Device),
            2 => Some(Self::Circular),
            _ => None,
        }
    }
}

/// Sink input record. 0x140 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SinkIn {
    pub kind: u8,
    pub in_use: u8,
    pub pad0: [u8; 2],
    pub node_id: u32,
    pub pad1: [u64; 3],
    pub name: [u8; 0x100],
    pub input_count: u32,
    pub inputs: [i8; VOICE_CHANNELS],
    pub pad2: u8,
    pub downmix_enabled: u8,
    pub downmix: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SinkOut {
    pub last_written_offset: u32,
    pub pad0: u32,
    pub pad1: [u64; 3],
}

/// Known effect discriminants. The wire field is a raw byte; unknown values stay `None`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum EffectKind {
    None = 0,
    BufferMix = 1,
    Aux = 2,
    Delay = 3,
    Reverb = 4,
    Reverb3d = 5,
    Biquad = 6,
    Limiter = 7,
    Capture = 8,
    Compressor = 9,
}

impl EffectKind {
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::None),
            1 => Some(Self::BufferMix),
            2 => Some(Self::Aux),
            3 => Some(Self::Delay),
            4 => Some(Self::Reverb),
            5 => Some(Self::Reverb3d),
            6 => Some(Self::Biquad),
            7 => Some(Self::Limiter),
            8 => Some(Self::Capture),
            9 => Some(Self::Compressor),
            _ => None,
        }
    }
}

/// Effect header plus 0xa0 type-specific bytes. 0xc0 bytes total.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct EffectIn {
    pub kind: u8,
    pub is_new: u8,
    pub enabled: u8,
    pub pad0: u8,
    pub mix_id: i32,
    pub buffer_address: u64,
    pub buffer_size: u64,
    pub order: i32,
    pub pad1: u32,
    pub specific: [u8; 0xa0],
}

/// Limiter parameters inside [`EffectIn::specific`]. 68 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimiterParam {
    pub input: [u8; VOICE_CHANNELS],
    pub output: [u8; VOICE_CHANNELS],
    pub channel_max: u16,
    pub channels: u16,
    pub sample_rate: i32,
    pub lookahead_max: i32,
    pub attack_time: i32,
    pub release_time: i32,
    pub lookahead: i32,
    pub attack: f32,
    pub release: f32,
    pub threshold: f32,
    pub input_gain: f32,
    pub output_gain: f32,
    pub delay_min: i32,
    pub delay_max: i32,
    pub status: u8,
    pub statistics_enabled: u8,
    pub statistics_reset: u8,
    pub reserved: u8,
}

/// Auxiliary effect routing. `send_info` is at byte 64.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct AuxParam {
    pub input: [u8; MIX_BUSES],
    pub output: [u8; MIX_BUSES],
    pub channels: u32,
    pub sample_rate: u32,
    pub capacity: u32,
    pub channel_max: u32,
    pub send_info: u64,
    pub send_storage: u64,
    pub return_info: u64,
    pub return_storage: u64,
    pub sample_size: u32,
    pub total_samples: u32,
    pub frame_samples: u32,
}

impl Default for SinkIn {
    fn default() -> Self {
        Self {
            kind: 0,
            in_use: 0,
            pad0: [0; 2],
            node_id: 0,
            pad1: [0; 3],
            name: [0; 0x100],
            input_count: 0,
            inputs: [0; VOICE_CHANNELS],
            pad2: 0,
            downmix_enabled: 0,
            downmix: [0.0; 4],
        }
    }
}

impl Default for EffectIn {
    fn default() -> Self {
        Self {
            kind: 0,
            is_new: 0,
            enabled: 0,
            pad0: 0,
            mix_id: 0,
            buffer_address: 0,
            buffer_size: 0,
            order: 0,
            pad1: 0,
            specific: [0; 0xa0],
        }
    }
}

// Wire layout from runtime/audren.h.
const _: () = {
    assert!(std::mem::size_of::<MixIn>() == 0x930);
    assert!(std::mem::size_of::<SinkIn>() == 0x140);
    assert!(std::mem::size_of::<EffectIn>() == 0xc0);
    assert!(std::mem::size_of::<LimiterParam>() == 68);
    assert!(std::mem::offset_of!(AuxParam, send_info) == 64);
};
