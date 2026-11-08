//! audren:u parameters, update-data records, and the server-side renderer.
//!
//! Sizes match the `_Static_assert`s in `runtime/audren.h` (MacNativeGames, MIT).
//! The render thread, guest update, and mixer bring-up are unimplemented.

use crate::mixer::Mixer;
use crate::Error;

pub const MIX_BUSES: usize = 24;
pub const VOICE_CHANNELS: usize = 6;
pub const WAVE_BUFFERS: usize = 4;
pub const BIQUADS: usize = 2;

/// Little-endian `"REV0"`. [`revision`] adds the revision in the top byte.
pub const REV_TAG: u32 = 0x3056_4552;
pub const WORK_BUFFER_BYTES: u32 = 0x1_0000;
pub const BEHAVIOR_OUT_BYTES: u32 = 0xb0;
pub const RENDER_INFO_OUT_BYTES: u32 = 0x10;

pub const fn revision(n: u32) -> u32 {
    REV_TAG.wrapping_add(n << 24)
}

/// Revision digit stored as an offset from `'0'` in the top byte.
pub const fn revision_number(revision: u32) -> u32 {
    let byte = revision >> 24;
    if byte >= b'0' as u32 {
        byte - b'0' as u32
    } else {
        0
    }
}

/// `AudioRendererParameterInternal`. 0x34 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Parameter {
    pub sample_rate: i32,
    pub sample_count: i32,
    pub mix_buffer_count: i32,
    pub submix_count: i32,
    pub voice_count: i32,
    pub sink_count: i32,
    pub effect_count: i32,
    pub performance_frame_count: i32,
    pub voice_drop_enabled: u8,
    pub unknown: u8,
    pub rendering_device: u8,
    pub execution_mode: u8,
    pub splitter_count: i32,
    pub splitter_destination_count: i32,
    pub external_context_size: u32,
    pub revision: u32,
}

/// `UpdateDataHeader`. 0x40 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct UpdateHeader {
    pub revision: u32,
    pub behavior: u32,
    pub memory_pools: u32,
    pub voices: u32,
    pub voice_resources: u32,
    pub effects: u32,
    pub mixes: u32,
    pub sinks: u32,
    pub performance: u32,
    pub splitters: u32,
    pub render_info: u32,
    pub reserved: [u32; 4],
    pub total: u32,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PoolState {
    Invalid = 0,
    New = 1,
    RequestDetach = 2,
    Detached = 3,
    RequestAttach = 4,
    Attached = 5,
    Released = 6,
}

impl PoolState {
    pub const fn from_wire(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Invalid),
            1 => Some(Self::New),
            2 => Some(Self::RequestDetach),
            3 => Some(Self::Detached),
            4 => Some(Self::RequestAttach),
            5 => Some(Self::Attached),
            6 => Some(Self::Released),
            _ => None,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PoolIn {
    pub address: u64,
    pub size: u64,
    pub state: u32,
    pub pad: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PoolOut {
    pub state: u32,
    pub pad: [u32; 3],
}

/// Voice channel resource. 0x70 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelIn {
    pub id: u32,
    pub mix: [f32; MIX_BUSES],
    pub in_use: u8,
    pub pad: [u8; 11],
}

/// Q14 biquad used by revision 14 and earlier.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Biquad {
    pub enable: u8,
    pub pad: u8,
    pub numerator: [i16; 3],
    pub denominator: [i16; 2],
}

/// Float biquad used by REV15. 0x18 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiquadFloat {
    pub enable: u8,
    pub pad: [u8; 3],
    pub numerator: [f32; 3],
    pub denominator: [f32; 2],
}

/// One queued wave buffer. 0x38 bytes. Empty buffers are consumed as soon as they are reached.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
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

/// Voice input record. 0x170 bytes. REV15 uses [`VoiceInRev15`] instead.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum VoiceRun {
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

/// DSP view of one client voice. Not a guest wire record.
#[derive(Clone, Debug, PartialEq)]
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

/// Mix input record. 0x930 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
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

const _: () = {
    use std::mem::{offset_of, size_of};

    assert!(size_of::<Parameter>() == 0x34);
    assert!(size_of::<UpdateHeader>() == 0x40);
    assert!(size_of::<ChannelIn>() == 0x70);
    assert!(size_of::<BiquadFloat>() == 0x18);
    assert!(size_of::<WaveBuffer>() == 0x38);
    assert!(size_of::<VoiceIn>() == 0x170);
    assert!(size_of::<VoiceInRev15>() == 0x188);
    assert!(size_of::<MixIn>() == 0x930);
    assert!(size_of::<SinkIn>() == 0x140);
    assert!(size_of::<EffectIn>() == 0xc0);
    assert!(size_of::<LimiterParam>() == 68);
    assert!(offset_of!(AuxParam, send_info) == 64);
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RendererPhase {
    /// Wire state 1. A new renderer has not been started.
    Stopped,
    /// Wire state 0. The render thread may run.
    Started,
}

/// One audren renderer. It owns its voice tables and its [`Mixer`].
///
/// `request_update`, `start`, and `stop` take the renderer lock in the C service.
/// Mixer calls other than open, close, and set-running run while that lock is held.
/// This scaffold does not start the thread or take a lock.
#[derive(Clone, Debug)]
pub struct Renderer {
    pub parameter: Parameter,
    pub phase: RendererPhase,
    pub revision: u32,
    pub time_limit: u32,
    pub behavior_flags: u64,
    pub elapsed_frames: u64,
    pub voice_drop: f32,
    pub mixer: Mixer,
    pub voices: Vec<ServerVoice>,
    pub pools: Vec<PoolIn>,
    pub mixes: Vec<MixIn>,
    pub sinks: Vec<SinkIn>,
    pub effects: Vec<EffectIn>,
    pub channels: Vec<ChannelIn>,
}

impl Renderer {
    pub fn from_parameter(parameter: Parameter) -> Self {
        Self {
            revision: parameter.revision,
            parameter,
            phase: RendererPhase::Stopped,
            time_limit: 0,
            behavior_flags: 0,
            elapsed_frames: 0,
            voice_drop: 1.0,
            mixer: Mixer::closed(),
            voices: Vec::new(),
            pools: Vec::new(),
            mixes: Vec::new(),
            sinks: Vec::new(),
            effects: Vec::new(),
            channels: Vec::new(),
        }
    }

    pub const fn sample_rate(&self) -> i32 {
        self.parameter.sample_rate
    }

    pub const fn sample_count(&self) -> i32 {
        self.parameter.sample_count
    }

    pub const fn mix_buffer_count(&self) -> i32 {
        self.parameter.mix_buffer_count
    }

    pub const fn phase(&self) -> RendererPhase {
        self.phase
    }

    /// Stored limit, or 100 when the client has not set one.
    pub const fn time_limit(&self) -> u32 {
        if self.time_limit == 0 {
            100
        } else {
            self.time_limit
        }
    }

    pub const fn set_time_limit(&mut self, limit: u32) {
        self.time_limit = limit;
    }

    pub const fn voice_drop(&self) -> f32 {
        self.voice_drop
    }

    pub const fn set_voice_drop(&mut self, value: f32) {
        self.voice_drop = value;
    }

    /// Open the mixer and the render thread. Memory-pool checks stay with the caller.
    pub fn start_service(&mut self) -> Result<(), Error> {
        let _renderer = self.phase;
        Err(Error::Unimplemented)
    }

    pub fn request_update(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        performance: &mut [u8],
    ) -> Result<(), Error> {
        let _buffers = (
            input.len(),
            output.len(),
            performance.len(),
            self.voices.len(),
            self.pools.len(),
            self.mixes.len(),
            self.sinks.len(),
            self.effects.len(),
            self.channels.len(),
        );
        Err(Error::Unimplemented)
    }

    pub fn start(&mut self) -> Result<(), Error> {
        let _phase = (self.phase, self.mixer.phase());
        Err(Error::Unimplemented)
    }

    pub fn stop(&mut self) -> Result<(), Error> {
        let _phase = (self.phase, self.mixer.phase());
        Err(Error::Unimplemented)
    }
}
