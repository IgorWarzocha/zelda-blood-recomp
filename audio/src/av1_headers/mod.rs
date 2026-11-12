// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
pub mod bits;
pub mod frame;
pub mod metadata;
pub mod obu;
mod parser;
pub mod refs;
pub mod sequence;
pub mod video;

pub use parser::{DecodePicture, Output, Parser};
pub use refs::PictureId;

/// A parse failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The data ended inside a syntax element or an OBU.
    EndOfData,
    /// The bitstream breaks a rule of the specification.
    Invalid(&'static str),
    /// Valid AV1 this crate does not handle.
    Unsupported(&'static str),
    /// A frame header arrived before any sequence header.
    MissingSequenceHeader,
    /// A frame uses a reference slot that holds no valid frame.
    MissingReference(u8),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EndOfData => write!(f, "AV1 data ended early"),
            Self::Invalid(what) => write!(f, "invalid AV1 bitstream: {what}"),
            Self::Unsupported(what) => write!(f, "unsupported AV1 feature: {what}"),
            Self::MissingSequenceHeader => write!(f, "AV1 frame before a sequence header"),
            Self::MissingReference(slot) => write!(f, "AV1 reference slot {slot} is empty"),
        }
    }
}

impl std::error::Error for Error {}
