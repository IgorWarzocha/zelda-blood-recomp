//! Final mix and the playback ring for one renderer.
//!
//! Open allocates the tables in `audio_mixer_open`. When [`crate::Host::subsystem_ready`]
//! is set, open also starts the default playback stream. Otherwise the ring keeps
//! each frame the way the C does without a device. The caller drives [`Mixer::render`]
//! and [`Mixer::pace`]. Pace's `now_ns` is [`crate::monotonic_ns`] once a device is open.

mod fx_guest;
mod fx_limit;
mod fx_run;
pub(crate) mod fx_state;
mod mix_fold;
pub(crate) mod mix_pass;
mod mix_sink;
mod mix_voice;
pub(crate) mod route;

use crate::Error;
use crate::audren::{EffectIn, MixIn, Parameter};
use crate::playback;
use crate::voice::MAX_FRAME;
use fx_state::EffectSlot;
use mix_pass::{MixBuffers, MixPass};
use mix_sink::SinkCursor;
use route::{SplitDest, SplitInfo};

pub const RING_FRAMES: usize = 16384;
/// Name returned for the television output device.
pub const DEVICE_NAME: &str = "AudioTvOutput";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MixerPhase {
    Closed,
    Open,
}

/// What the render thread should do at `now_ns`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Pace {
    /// Render one frame now. The frame clock restarts after this frame.
    Now,
    /// The queue is well above the target. Wait, then decide again.
    /// The render thread restarts the frame clock after the wait.
    WaitNs(u64),
    /// No device clock. Render on the host timer.
    Timer,
    /// The device is pacing and the queue is near its target. One frame on
    /// the host clock, stretched by this many thousandths (950..=1050).
    Even(u16),
}

/// Playback owner for one [`crate::Renderer`].
#[derive(Clone, Debug)]
pub struct Mixer {
    phase: MixerPhase,
    buf: Vec<f32>,
    nbuf: i32,
    frame: i32,
    offset: Vec<i32>,
    split: Vec<SplitInfo>,
    dest: Vec<SplitDest>,
    slots: Vec<EffectSlot>,
    cursors: Vec<SinkCursor>,
    ring: Vec<f32>,
    wr: u64,
    playing: bool,
    device_ok: bool,
    target: i32,
    /// Device period in frames. Zero until a playback stream reports one.
    period: i32,
    stall_ns: u64,
    pulled_ns: u64,
    flush_until: u64,
    stop_epoch: u32,
    prefill: i32,
    rate: i32,
    /// Device volume from the audio-device service.
    volume: f32,
    reported: u32,
    last_output: Vec<f32>,
    playback: Option<std::sync::Arc<crate::device::Playback>>,
}

impl Mixer {
    pub fn closed() -> Self {
        Self {
            phase: MixerPhase::Closed,
            buf: Vec::new(),
            nbuf: 0,
            frame: 0,
            offset: Vec::new(),
            split: Vec::new(),
            dest: Vec::new(),
            slots: Vec::new(),
            cursors: Vec::new(),
            ring: Vec::new(),
            wr: 0,
            playing: false,
            device_ok: false,
            target: 0,
            period: 0,
            stall_ns: 0,
            pulled_ns: 0,
            flush_until: 0,
            stop_epoch: 0,
            prefill: 4,
            rate: 0,
            volume: 1.0,
            reported: 0,
            last_output: Vec::new(),
            playback: None,
        }
    }

    pub const fn phase(&self) -> MixerPhase {
        self.phase
    }
    pub const fn rate(&self) -> i32 {
        self.rate
    }
    pub const fn running(&self) -> bool {
        self.playing
    }
    pub const fn volume(&self) -> f32 {
        self.volume
    }
    pub const fn queued_blocks(&self) -> i32 {
        self.prefill
    }
    pub fn latest(&self) -> &[f32] {
        &self.last_output
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = if volume.is_finite() { volume } else { 0.0 };
    }

    /// Allocate mixer tables. `playing` is true when the renderer state is started.
    pub fn open(&mut self, parameter: &Parameter, playing: bool) -> Result<(), Error> {
        let frame = parameter.sample_count;
        let buffers = parameter.mix_buffer_count;
        if frame <= 0 || frame > MAX_FRAME as i32 || buffers <= 0 || buffers > 512 {
            return Err(Error::Rejected("audio mixer frame / buffer count"));
        }
        if parameter.sample_rate <= 0 || parameter.submix_count < 0 || parameter.submix_count >= 256
        {
            return Err(Error::Rejected("audio mixer sample rate"));
        }
        if parameter.splitter_count < 0
            || parameter.splitter_destination_count < 0
            || parameter.effect_count < 0
            || parameter.sink_count < 0
        {
            return Err(Error::Rejected("audio mixer tables"));
        }
        let mut prefill =
            playback::prefill_blocks(&std::env::var("TOTK_AUDIO_PREFILL_MS").unwrap_or_default());
        if prefill < 0 {
            prefill = 4;
        }
        *self = Self {
            phase: MixerPhase::Open,
            buf: vec![0.0; buffers as usize * frame as usize],
            nbuf: buffers,
            frame,
            offset: vec![0; parameter.submix_count as usize + 1],
            split: (0..parameter.splitter_count)
                .map(|_| SplitInfo::empty())
                .collect(),
            dest: (0..parameter.splitter_destination_count)
                .map(|_| SplitDest::empty())
                .collect(),
            slots: (0..parameter.effect_count)
                .map(|_| EffectSlot::new())
                .collect(),
            cursors: (0..parameter.sink_count)
                .map(|_| SinkCursor::default())
                .collect(),
            ring: vec![0.0; RING_FRAMES * 2],
            wr: 0,
            playing,
            device_ok: false,
            target: frame * prefill,
            period: 0,
            stall_ns: 50_000_000,
            pulled_ns: 0,
            flush_until: 0,
            stop_epoch: 0,
            prefill,
            rate: parameter.sample_rate,
            volume: self.volume,
            reported: 0,
            last_output: Vec::new(),
            playback: None,
        };
        if let Some(opened) = crate::device::open(self.rate, self.frame, self.prefill, playing) {
            self.target = opened.target;
            self.period = opened.period;
            self.stall_ns = opened.stall_ns;
            self.device_ok = true;
            self.playback = Some(opened.playback);
        }
        Ok(())
    }

    pub fn set_running(&mut self, running: bool) -> Result<(), Error> {
        if self.phase == MixerPhase::Open {
            if !running {
                self.flush_until = self.wr;
                self.stop_epoch = self.stop_epoch.wrapping_add(1);
            }
            self.playing = running;
            if let Some(playback) = &self.playback {
                playback.set_running(running);
            }
        }
        Ok(())
    }

    pub fn close(&mut self) -> Result<(), Error> {
        let volume = self.volume;
        *self = Self::closed();
        self.volume = volume;
        Ok(())
    }

    pub fn update_routing(
        &mut self,
        revision: u32,
        splitters: &[u8],
        mix_bytes: &[u8],
        mixes: &mut [MixIn],
    ) -> Result<(), Error> {
        self.load_splitters(revision, splitters)?;
        route::update_mixes(mix_bytes, mixes, mixes.len() as i32)
    }

    pub fn load_splitters(&mut self, revision: u32, splitters: &[u8]) -> Result<(), Error> {
        if self.phase != MixerPhase::Open {
            return Err(Error::Rejected("audio mixer is closed"));
        }
        route::update_splitters(revision, splitters, &mut self.split, &mut self.dest)
    }

    pub fn effect_slot(&self, id: usize) -> Option<&EffectSlot> {
        self.slots.get(id)
    }

    pub fn update_effects(&mut self, revision: u32, effects: &[EffectIn]) -> Result<(), Error> {
        if self.phase != MixerPhase::Open {
            return Err(Error::Rejected("audio mixer is closed"));
        }
        fx_state::update(revision, effects, &mut self.slots)
    }

    pub fn sink_written(&self, id: i32) -> Result<u32, Error> {
        Ok(self
            .cursors
            .get(id as usize)
            .map(|cursor| cursor.written)
            .unwrap_or(0))
    }

    pub fn render(&mut self, seconds: f64, pass: &mut MixPass<'_>) -> Result<(), Error> {
        let _seconds = seconds;
        if self.phase != MixerPhase::Open {
            return Ok(());
        }
        let output = mix_pass::run(
            &mut MixBuffers {
                buf: &mut self.buf,
                frame: self.frame as usize,
                nbuf: self.nbuf,
                offset: &mut self.offset,
                splits: &self.split,
                dests: &mut self.dest,
                slots: &mut self.slots,
                cursors: &mut self.cursors,
                reported: &mut self.reported,
                volume: self.volume,
                rate: self.rate,
            },
            pass,
        )?;
        self.push(&output);
        Ok(())
    }

    pub fn pace(&self, now_ns: u64) -> Result<Pace, Error> {
        if self.phase != MixerPhase::Open {
            return Ok(Pace::Timer);
        }
        if let Some(playback) = &self.playback {
            return Ok(playback::pace(
                true,
                self.playing,
                playback.pulled_ns(),
                self.stall_ns,
                playback.queued(),
                self.target,
                self.period,
                self.frame,
                self.rate,
                now_ns,
            ));
        }
        Ok(playback::pace(
            false,
            self.playing,
            self.pulled_ns,
            self.stall_ns,
            self.wr,
            self.target,
            self.period,
            self.frame,
            self.rate,
            now_ns,
        ))
    }

    fn push(&mut self, interleaved: &[f32]) {
        if let Some(playback) = &self.playback {
            playback.push(interleaved);
        } else {
            self.wr = playback::push(&mut self.ring, self.wr, interleaved);
        }
        self.last_output = interleaved.to_vec();
    }
}
