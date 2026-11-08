//! Media host overrides.
//!
//! `ov_media.c` is the Opus decoder, `ov_movie.c` is the VP9 movie decoder, and
//! `ov_codec.c` is the VP9 and AV1 buffer decoder. Bitstream libraries are not
//! linked; the result codes around those calls follow the C override.

mod codec;
mod movie;
mod opus;
mod pool;

pub use codec::{Video, DECODERS, FENCE_TAG, NOT_READY, QUEUED, SLOTS};
pub use movie::{
    Constructed, MediaFormat, Movies, OutputFormat, FLAG_EOS, FORMAT_NV12, IN_CAP, MODE_BUFFER,
    ST_ERROR, ST_NOT_CONFIGURED, ST_NO_INPUT, ST_NO_OUTPUT, ST_NULL, ST_OK, ST_UNSUPPORTED, TYPE_VP9,
};
pub use opus::{finish_decode, begin_decode, DecodeError, Opus, Prepared, INVALID as CODEC_INVALID, WORK_SIZE};
pub use pool::{calculate, init_pool, init_pool_nomode, native_image_handle, video_finalize, video_initialize, PAGE};

pub const SOURCES: &[&str] = &[
    "runtime/ov_media.c",
    "runtime/ov_movie.c",
    "runtime/ov_codec.c",
];
