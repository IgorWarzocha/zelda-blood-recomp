//! Media host overrides.
//!
//! `runtime/ov_media.c` is the Opus decoder, `runtime/ov_movie.c` is the VP9
//! movie decoder, and `runtime/ov_codec.c` is the VP9 and AV1 buffer decoder.
//! No decoder is created in this scaffold.

pub const SOURCES: &[&str] = &[
    "runtime/ov_media.c",
    "runtime/ov_movie.c",
    "runtime/ov_codec.c",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    Vp9,
    Av1,
}

/// Guest address of an `nn::codec` Opus decoder object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OpusDecoder(pub u64);

/// Guest address of a movie or buffer video decoder object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VideoDecoder(pub u64);

pub fn install() -> Result<(), crate::Error> {
    Err(crate::Error::Unimplemented)
}
