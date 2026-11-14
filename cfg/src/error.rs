//! Failures a configuration call can report.
//!
//! The C runtime aborts on a missing menu row, a conflicting image word, and an
//! OoT resolution it does not know. Those are [`Error`] values here. A failed
//! `totk.ini` write leaves the in-memory values dirty.

use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// `cfg_value` was asked for a name with no menu row.
    NoMenuRow,
    /// `totk.ini` was not written. Memory is unchanged.
    SaveFailed,
    /// The requested settings file exists but could not be loaded safely.
    LoadFailed,
    /// The HeapDef table was not rewritten.
    HeapDef(HeapDefError),
    /// The loaded instruction at `address` is not the original word.
    ImageConflict {
        address: u64,
    },
    /// OoT was asked for a `TOTK_OUTPUT_RES` other than `game` or `1920x1080`.
    OutputRes,
    /// Generated sets were given without the patch-page address.
    NoPatchPage,
    FsrPreset,
    FsrConflict,
    FsrOutput,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum HeapDefError {
    /// The frame is already the shipped size.
    Unchanged,
    /// The zstd frame needs a dictionary.
    Dictionary,
    /// The bytes are not a sized zstd frame of at most 64 MiB.
    Frame,
    /// The table is not little-endian BYML 2 through 7 with both heap sizes.
    Layout,
    /// The rewritten table could not be compressed.
    Compress,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoMenuRow => f.write_str("setting has no menu row"),
            Self::SaveFailed => f.write_str("totk.ini was not written"),
            Self::LoadFailed => f.write_str("totk.ini could not be loaded"),
            Self::HeapDef(reason) => write!(f, "HeapDef table was not rewritten ({reason})"),
            Self::ImageConflict { address } => write!(f, "loaded image conflicts at {address:#x}"),
            Self::OutputRes => f.write_str("OoT output resolution is not game or 1920x1080"),
            Self::NoPatchPage => f.write_str("patch sets need a page address"),
            Self::FsrPreset => f.write_str("FSR411_PRESET must be off, quality, balanced or performance; legacy FSR411 must be 0 or 1"),
            Self::FsrConflict => f.write_str("FSR411 conflicts with FSR411_PRESET; remove the legacy setting"),
            Self::FsrOutput => f.write_str("FSR presets require 1920x1080 output"),
        }
    }
}

impl fmt::Display for HeapDefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unchanged => "unchanged",
            Self::Dictionary => "dictionary",
            Self::Frame => "frame",
            Self::Layout => "layout",
            Self::Compress => "compress",
        })
    }
}

impl std::error::Error for Error {}
impl std::error::Error for HeapDefError {}
