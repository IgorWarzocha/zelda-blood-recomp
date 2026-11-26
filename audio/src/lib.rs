//! Host audio and movie playback.
//!
//! Wire records follow `runtime/audren.h`. Opening a mixer, rendering a frame,
//! and decoding voice samples follow `audio_mixer.c`.

#![deny(unsafe_code)]

mod adpcm;
#[cfg(feature = "adpcm-perf")]
pub use adpcm::perf::benchmark as benchmark_adpcm_capture;
pub mod audren;
mod av1_backend;
mod av1_decode;
mod av1_gpu;
mod av1_headers;
mod av1_worker;
mod biquad_filter;
mod clock;
pub mod codec;
mod codec_flow;
mod codec_nv12;
mod codec_pixels;
mod codec_registry;
mod device;
pub mod effects;
mod fx_guest;
mod fx_limit;
mod fx_result;
mod fx_run;
mod fx_state;
mod fx_update;
mod guest;
pub mod host;
pub mod input;
mod mix_bytes;
mod mix_fold;
mod mix_pass;
mod mix_sink;
mod mix_voice;
pub mod mixer;
pub mod movie;
mod movie_host;
mod movie_io;
mod movie_life;
mod movie_pace;
mod movie_worker;
pub mod opus;
mod opus_lib;
mod pcm;
mod picture;
mod playback;
pub mod reverb;
mod route;
pub mod runtime;
mod voice;
mod volume;
mod vp9_decode;
mod wire_copy;
mod wire_read;

pub use audren::Renderer;
pub use codec::VideoDecoder;
pub use device::monotonic_ns;
pub use effects::EffectDsp;
pub use guest::{CpuVisibility, GuestMemory};
pub use host::Host;
pub use input::Capture;
pub use mixer::Mixer;
pub use movie::{Movie, MovieHost};
pub use opus::OpusDecoder;
pub use picture::I420;
pub use reverb::Reverb3d;
pub use volume::set_master_volume;

/// Failure from a mixer, movie, or codec transition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unimplemented,
    /// A condition the C runtime treats as fatal.
    Rejected(&'static str),
    /// Codec result `0x1c266f`. The game wrapper tries again.
    NotReady,
    /// `nn::codec` invalid-argument result.
    InvalidArgument,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unimplemented => f.write_str("unimplemented"),
            Error::Rejected(reason) => f.write_str(reason),
            Error::NotReady => f.write_str("not ready"),
            Error::InvalidArgument => f.write_str("invalid argument"),
        }
    }
}

impl std::error::Error for Error {}
