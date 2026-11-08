//! Final mix and SDL playback stream for one renderer.
//!
//! The C mixer renders under the renderer lock, except open, close, and set-running.
//! The playback ring is 16384 stereo frames. This scaffold stores none of it.

use crate::audren::{BiquadFloat, BIQUADS, MIX_BUSES};
use crate::Error;

pub const MAX_FRAME: usize = 1024;
pub const RING_FRAMES: usize = 16384;
/// Name returned for the television output device.
pub const DEVICE_NAME: &str = "AudioTvOutput";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MixerPhase {
    Closed,
    Open,
}

/// What the render thread should do at `now_ns`.
///
/// The C pace function returns 0, a positive wait, or -1 for these three cases.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Pace {
    Now,
    WaitNs(u64),
    Timer,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitDestination {
    pub volume: [f32; MIX_BUSES],
    pub destination: i32,
    pub used: bool,
    pub biquads: [BiquadFloat; BIQUADS],
}

/// Playback owner for one [`crate::Renderer`]. Device open and the mix pass are unimplemented.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mixer {
    phase: MixerPhase,
    rate: i32,
    running: bool,
    /// Host volume applied on top of the game mix. 1.0 leaves the game mix unchanged.
    volume: f32,
}

impl Mixer {
    pub const fn closed() -> Self {
        Self {
            phase: MixerPhase::Closed,
            rate: 0,
            running: false,
            volume: 1.0,
        }
    }

    pub const fn phase(self) -> MixerPhase {
        self.phase
    }

    pub const fn rate(self) -> i32 {
        self.rate
    }

    pub const fn running(self) -> bool {
        self.running
    }

    pub const fn volume(self) -> f32 {
        self.volume
    }

    pub const fn set_volume(mut self, volume: f32) -> Self {
        self.volume = volume;
        self
    }

    pub const fn open(self, sample_rate: i32) -> Result<Self, Error> {
        let _rate = (self.phase, sample_rate);
        Err(Error::Unimplemented)
    }

    pub const fn set_running(self, running: bool) -> Result<Self, Error> {
        let _running = (self.phase, self.running, running);
        Err(Error::Unimplemented)
    }

    pub const fn close(self) -> Result<Self, Error> {
        match self.phase {
            MixerPhase::Closed | MixerPhase::Open => Err(Error::Unimplemented),
        }
    }

    pub fn update_routing(
        &mut self,
        splitters: &[u8],
        mixes: &[u8],
        mix_count: i32,
    ) -> Result<(), Error> {
        let _sizes = (self.phase, splitters.len(), mixes.len(), mix_count);
        Err(Error::Unimplemented)
    }

    pub const fn update_effects(self, effect_count: i32) -> Result<(), Error> {
        let _count = (self.phase, effect_count);
        Err(Error::Unimplemented)
    }

    pub const fn effect_result(self, id: i32, bytes: u32) -> Result<(), Error> {
        let _id = (self.phase, id, bytes);
        Err(Error::Unimplemented)
    }

    pub const fn sink_written(self, id: i32) -> Result<u32, Error> {
        let _id = (self.phase, id);
        Err(Error::Unimplemented)
    }

    pub const fn render(self, seconds: f64) -> Result<(), Error> {
        let _seconds = (self.phase, self.running);
        let _seconds = seconds;
        Err(Error::Unimplemented)
    }

    pub const fn pace(self, now_ns: u64) -> Result<Pace, Error> {
        let _now = (self.phase, self.running, now_ns);
        Err(Error::Unimplemented)
    }
}
