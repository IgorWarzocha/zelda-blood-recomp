//! Media host overrides.
//!
//! `ov_media.c` is the Opus decoder, `ov_movie.c` is the VP9 movie decoder, and
//! `ov_codec.c` is the VP9 and AV1 buffer decoder. Bitstream libraries are not
//! linked; the result codes around those calls follow the C override.

mod codec;
pub mod audio_runtime;
pub mod audio_input;
mod movie;
mod opus;
mod pool;

pub use codec::{DECODERS, FENCE_TAG, NOT_READY, QUEUED, SLOTS, Video};
pub use movie::{
    Constructed, FLAG_EOS, FORMAT_NV12, IN_CAP, MODE_BUFFER, MediaFormat, Movies, OutputFormat,
    ST_ERROR, ST_NO_INPUT, ST_NO_OUTPUT, ST_NOT_CONFIGURED, ST_NULL, ST_OK, ST_UNSUPPORTED,
    TYPE_VP9,
};
pub use opus::{
    DecodeError, INVALID as CODEC_INVALID, Opus, Prepared, WORK_SIZE, begin_decode, finish_decode,
};
pub use pool::{
    PAGE, calculate, init_pool, init_pool_nomode, native_image_handle, video_finalize,
    video_initialize,
};

pub const SOURCES: &[&str] = &[
    "runtime/ov_media.c",
    "runtime/ov_movie.c",
    "runtime/ov_codec.c",
];
