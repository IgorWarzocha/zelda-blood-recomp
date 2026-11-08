//! Host audio and movie playback.
//!
//! Wire types follow `runtime/audren.h`, `runtime/audio_effects.h`, `runtime/audio_reverb.h`,
//! and `runtime/movie.h`. Guest demux stays in guest code. Opening a device, mixing, and
//! decoding return [`Error::Unimplemented`].

#![forbid(unsafe_code)]

pub mod audren;
pub mod codec;
pub mod effects;
pub mod host;
pub mod input;
pub mod mixer;
pub mod movie;
pub mod opus;
pub mod reverb;

pub use audren::Renderer;
pub use codec::VideoDecoder;
pub use effects::EffectDsp;
pub use host::Host;
pub use input::Capture;
pub use mixer::Mixer;
pub use movie::{Movie, MovieHost};
pub use opus::OpusDecoder;
pub use reverb::Reverb3d;

/// A named transition that this scaffold does not perform yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unimplemented,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unimplemented => f.write_str("unimplemented"),
        }
    }
}

impl std::error::Error for Error {}
