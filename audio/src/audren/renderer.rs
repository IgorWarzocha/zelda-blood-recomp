//! One audren renderer and the service calls that open, start, and stop it.

use super::{ChannelIn, EffectIn, MixIn, Parameter, PoolIn, ServerVoice, SinkIn};
use crate::Error;
use crate::clock;
use crate::guest::GuestMemory;
use crate::mixer::Mixer;
use crate::mixer::mix_pass::MixPass;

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
/// [`crate::runtime::Runtime`] owns the lock and render thread for service use.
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
    pub(super) update_logged: bool,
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
            update_logged: false,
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

    /// Open the mixer tables. The caller drives [`Self::mix`]; this does not start a thread.
    pub fn start_service(&mut self) -> Result<(), Error> {
        let rate = self.parameter.sample_rate;
        if rate != 48_000 && rate != 32_000 {
            return Err(Error::Rejected("unsupported output rate"));
        }
        let parameter = self.parameter;
        if parameter.sample_count <= 0
            || parameter.sample_count > 4800
            || parameter.voice_count <= 0
            || parameter.voice_count > 1024
            || parameter.sink_count <= 0
            || parameter.sink_count > 256
            || parameter.effect_count < 0
            || parameter.effect_count > 4096
            || parameter.submix_count < 0
            || parameter.submix_count >= 256
        {
            return Err(Error::Rejected("renderer counts"));
        }
        self.mixer
            .open(&parameter, self.phase == RendererPhase::Started)?;
        self.ensure_tables();
        Ok(())
    }

    pub fn request_update(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        performance_size: usize,
    ) -> Result<(), Error> {
        super::update::apply(self, input, output, performance_size)
    }

    pub fn start(&mut self) -> Result<(), Error> {
        self.phase = RendererPhase::Started;
        self.mixer.set_running(true)
    }

    pub fn stop(&mut self) -> Result<(), Error> {
        self.phase = RendererPhase::Stopped;
        self.mixer.set_running(false)
    }

    /// One render tick from `render_thread`: prepare, mix, then advance the voice clock.
    pub fn mix(&mut self, memory: &mut GuestMemory) -> Result<(), Error> {
        if self.phase != RendererPhase::Started {
            return Ok(());
        }
        let seconds = self.parameter.sample_count as f64 / self.parameter.sample_rate as f64;
        clock::prepare(&mut self.voices);
        self.mixer.render(
            seconds,
            &mut MixPass {
                memory,
                voices: &mut self.voices,
                channels: &self.channels,
                mixes: &self.mixes,
                sinks: &self.sinks,
                effects: &self.effects,
                revision: self.revision,
                voice_count: self.parameter.voice_count,
                submix_count: self.parameter.submix_count,
            },
        )?;
        clock::advance(&mut self.voices, seconds);
        self.elapsed_frames += 1;
        Ok(())
    }

    fn ensure_tables(&mut self) {
        let voices = self.parameter.voice_count.max(0) as usize;
        let sinks = self.parameter.sink_count.max(0) as usize;
        let effects = self.parameter.effect_count.max(0) as usize;
        let mixes = self.parameter.submix_count.max(0) as usize + 1;
        if self.voices.is_empty() {
            self.voices.resize(voices, ServerVoice::default());
        }
        if self.channels.is_empty() {
            self.channels.resize(voices * 6, ChannelIn::default());
        }
        if self.mixes.is_empty() {
            self.mixes.resize(mixes, MixIn::default());
        }
        if self.sinks.is_empty() {
            self.sinks.resize(sinks, SinkIn::default());
        }
        if self.effects.is_empty() {
            self.effects.resize(effects, EffectIn::default());
        }
        if self.pools.is_empty() {
            self.pools.resize(effects + 4 * voices, PoolIn::default());
        }
    }
}
