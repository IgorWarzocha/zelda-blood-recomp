//! Voice wire records and the server-side voice.

use super::{BIQUADS, Biquad, BiquadFloat, PlayState, VOICE_CHANNELS, WAVE_BUFFERS, WaveBuffer};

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

// Apply one client voice record, as in update_voice (audren.c).
fn reset(voice: &mut ServerVoice) {
    voice.valid = [false; WAVE_BUFFERS];
    voice.pending = [false; WAVE_BUFFERS];
    voice.state = VoiceRun::Stopped;
    voice.flush = 0;
    voice.flush_from = 0;
    voice.index = 0;
    voice.offset = 0;
    voice.fraction = 0.0;
    voice.loops_done = 0;
    voice.played = 0;
    voice.consumed = 0;
    voice.adpcm = Default::default();
    voice.biquad_state = [[[0.0; 2]; 6]; 2];
}

pub(super) fn apply(voice: &mut ServerVoice, input: VoiceIn) -> Result<(), crate::Error> {
    if input.is_new != 0 || input.in_use == 0 {
        reset(voice);
    }
    voice.input = input;
    voice.use_float_biquads = false;
    if input.in_use == 0 {
        return Ok(());
    }
    if input.wave_buffer_index as usize >= WAVE_BUFFERS {
        return Err(crate::Error::Rejected("wave buffer index"));
    }
    if input.is_new != 0 {
        voice.index = u32::from(input.wave_buffer_index);
    }
    if input.play_state == PlayState::Started as u8 {
        voice.state = VoiceRun::Started;
    } else if input.play_state == PlayState::Paused as u8 {
        voice.state = VoiceRun::Paused;
    } else if voice.state != VoiceRun::Stopped {
        voice.state = VoiceRun::Stopping;
    }
    for index in 0..WAVE_BUFFERS {
        let wave: WaveBuffer = input.wave_buffers[index];
        if wave.sent == 0 {
            voice.buffers[index] = wave;
            voice.pending[index] = true;
        }
    }
    voice.flush = voice
        .flush
        .wrapping_add(u32::from(input.flush_wave_buffer_count));
    voice.flush_from = u32::from(input.wave_buffer_index);
    if input.clear_voice_drop != 0 {
        voice.drops = 0;
    }
    Ok(())
}

// Wire layout from runtime/audren.h.
const _: () = {
    assert!(std::mem::size_of::<VoiceIn>() == 0x170);
    assert!(std::mem::size_of::<VoiceInRev15>() == 0x188);
};
