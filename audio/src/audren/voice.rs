//! Voice wire records and the server-side voice.

use super::{BIQUADS, Biquad, BiquadFloat, VOICE_CHANNELS, WAVE_BUFFERS, WaveBuffer};

/// Voice input record. 0x170 bytes. REV15 uses [`VoiceInRev15`] instead.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VoiceIn {
    pub id: u32,
    pub node_id: u32,
    pub is_new: u8,
    pub in_use: u8,
    pub play_state: u8,
    pub sample_format: u8,
    pub sample_rate: u32,
    pub priority: i32,
    pub sort_order: i32,
    pub channel_count: u32,
    pub pitch: f32,
    pub volume: f32,
    pub biquads: [Biquad; BIQUADS],
    pub wave_buffer_count: u32,
    pub wave_buffer_index: u16,
    pub pad0: u16,
    pub pad1: u32,
    pub extra_address: u64,
    pub extra_size: u64,
    pub mix_id: i32,
    pub splitter_id: u32,
    pub wave_buffers: [WaveBuffer; WAVE_BUFFERS],
    pub channel_ids: [i32; VOICE_CHANNELS],
    pub clear_voice_drop: u8,
    pub flush_wave_buffer_count: u8,
    pub pad2: [u8; 2],
    pub flags: u8,
    pub pad3: u8,
    pub src_quality: u8,
    pub pad4: [u8; 17],
}

/// REV15 voice input. The two biquads widen from Q14 to float, shifting the tail by 24 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceInRev15 {
    pub id: u32,
    pub node_id: u32,
    pub is_new: u8,
    pub in_use: u8,
    pub play_state: u8,
    pub sample_format: u8,
    pub sample_rate: u32,
    pub priority: i32,
    pub sort_order: i32,
    pub channel_count: u32,
    pub pitch: f32,
    pub volume: f32,
    pub biquads: [BiquadFloat; BIQUADS],
    pub wave_buffer_count: u32,
    pub wave_buffer_index: u16,
    pub pad0: u16,
    pub pad1: u32,
    pub extra_address: u64,
    pub extra_size: u64,
    pub mix_id: i32,
    pub splitter_id: u32,
    pub wave_buffers: [WaveBuffer; WAVE_BUFFERS],
    pub channel_ids: [i32; VOICE_CHANNELS],
    pub clear_voice_drop: u8,
    pub flush_wave_buffer_count: u8,
    pub pad2: [u8; 2],
    pub flags: u8,
    pub pad3: u8,
    pub src_quality: u8,
    pub pad4: [u8; 17],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct VoiceOut {
    pub played_samples: u64,
    pub wave_buffers_consumed: u32,
    pub voice_drops: u32,
}

/// Client play state plus `Stopping`, which lasts until the next rendered frame.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum VoiceRun {
    #[default]
    Stopped,
    Started,
    Paused,
    Stopping,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct AdpcmCursor {
    pub history: [i16; 2],
    pub buffer: i32,
    pub at: u64,
}

impl Default for AdpcmCursor {
    fn default() -> Self {
        Self {
            history: [0; 2],
            buffer: -1,
            at: 0,
        }
    }
}

/// DSP view of one client voice. Not a guest wire record.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerVoice {
    pub input: VoiceIn,
    pub float_biquads: [BiquadFloat; BIQUADS],
    pub use_float_biquads: bool,
    pub buffers: [WaveBuffer; WAVE_BUFFERS],
    pub valid: [bool; WAVE_BUFFERS],
    pub pending: [bool; WAVE_BUFFERS],
    pub state: VoiceRun,
    pub flush: u32,
    pub flush_from: u32,
    pub index: u32,
    pub offset: u64,
    pub fraction: f64,
    pub loops_done: i32,
    pub played: u64,
    pub consumed: u32,
    pub drops: u32,
    pub adpcm: AdpcmCursor,
    /// Filter, channel, then the two transposed direct-form II delays.
    pub biquad_state: [[[f32; 2]; VOICE_CHANNELS]; BIQUADS],
}
