//! Failures from reading an ExeFS, placing an NSO, or relocating it.

use std::fmt;
use std::path::PathBuf;

use crate::record::ModuleName;

/// Which relocation table contained a bad entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RelocTable {
    Rela,
    JumpSlot,
    Relr,
}

impl RelocTable {
    fn label(self) -> &'static str {
        match self {
            Self::Rela => "RELA",
            Self::JumpSlot => "JUMP_SLOT",
            Self::Relr => "RELR",
        }
    }
}

/// Why [`crate::load`] did not return modules.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoadError {
    EmptyLayout,
    OutOfOrder {
        name: ModuleName,
    },
    Duplicate {
        name: ModuleName,
    },
    UnalignedBase {
        name: ModuleName,
    },
    ZeroSize {
        name: ModuleName,
    },
    AddressLimit {
        name: ModuleName,
    },
    Overlap {
        name: ModuleName,
    },
    Read {
        name: ModuleName,
        path: PathBuf,
        detail: String,
    },
    TooLarge {
        name: ModuleName,
        len: u64,
    },
    NotNso {
        name: ModuleName,
    },
    Truncated {
        name: ModuleName,
    },
    SegmentFile {
        name: ModuleName,
        segment: u8,
    },
    Lz4 {
        name: ModuleName,
        segment: u8,
    },
    ImageSize {
        name: ModuleName,
        image: u64,
        layout: u64,
    },
    SegmentOrder {
        name: ModuleName,
    },
    DataAlign {
        name: ModuleName,
    },
    SegmentImage {
        name: ModuleName,
        segment: u8,
    },
    ImageEnd {
        name: ModuleName,
    },
    MissingMod0 {
        name: ModuleName,
    },
    Dynamic {
        name: ModuleName,
    },
    SymbolName {
        name: ModuleName,
        index: u32,
    },
    Relocation {
        name: ModuleName,
        table: RelocTable,
        index: u64,
        offset: u64,
    },
    RelocationType {
        name: ModuleName,
        index: u64,
        reloc_type: u32,
    },
    SymbolIndex {
        name: ModuleName,
        index: u64,
        symbol: u32,
    },
    Unresolved {
        name: ModuleName,
        symbol: String,
    },
    IdentityMissing,
    IdentityMismatch {
        name: ModuleName,
        offset: u64,
        actual: u64,
        expected: u64,
    },
    IdentityAbsent,
    ImagePatch {
        address: u64,
        expected: u32,
        actual: Option<u32>,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyLayout => write!(f, "layout is empty"),
            Self::ImagePatch {
                address,
                expected,
                actual,
            } => write!(
                f,
                "image patch at {address:#x} expected {expected:#010x}, found {actual:?}"
            ),
            Self::OutOfOrder { name } => write!(f, "{name} is out of load order"),
            Self::Duplicate { name } => write!(f, "{name} is listed twice"),
            Self::UnalignedBase { name } => write!(f, "{name} base is not 2 MiB aligned"),
            Self::ZeroSize { name } => write!(f, "{name} has an empty image"),
            Self::AddressLimit { name } => write!(f, "{name} ends above the 39-bit address limit"),
            Self::Overlap { name } => write!(f, "{name} overlaps another module"),
            Self::Read { name, path, detail } => {
                write!(f, "cannot read {name} at {}: {detail}", path.display())
            }
            Self::TooLarge { name, len } => {
                write!(f, "{name} is {len:#x} bytes on disk, past the read limit")
            }
            Self::NotNso { name } => write!(f, "{name} is not an NSO"),
            Self::Truncated { name } => write!(f, "{name} is shorter than an NSO header"),
            Self::SegmentFile { name, segment } => {
                write!(f, "{name} segment {segment} lies outside the file")
            }
            Self::Lz4 { name, segment } => {
                write!(f, "{name} segment {segment} LZ4 data is corrupt")
            }
            Self::ImageSize {
                name,
                image,
                layout,
            } => {
                write!(
                    f,
                    "{name} image is {image:#x} bytes, layout says {layout:#x}"
                )
            }
            Self::SegmentOrder { name } => write!(f, "{name} segments are out of order"),
            Self::DataAlign { name } => write!(f, "{name} data segment is not page aligned"),
            Self::SegmentImage { name, segment } => {
                write!(f, "{name} segment {segment} exceeds the image")
            }
            Self::ImageEnd { name } => write!(f, "{name} image size overflows"),
            Self::MissingMod0 { name } => write!(f, "{name} has no MOD0 header"),
            Self::Dynamic { name } => write!(f, "{name} dynamic section is incomplete"),
            Self::SymbolName { name, index } => write!(f, "{name} symbol {index} has a bad name"),
            Self::Relocation {
                name,
                table,
                index,
                offset,
            } => write!(
                f,
                "{} relocation {index} in {name} writes {offset:#x}, outside the data segment",
                table.label()
            ),
            Self::RelocationType {
                name,
                index,
                reloc_type,
            } => {
                write!(f, "{name} relocation {index} has type {reloc_type}")
            }
            Self::SymbolIndex {
                name,
                index,
                symbol,
            } => {
                write!(f, "{name} relocation {index} names symbol {symbol}")
            }
            Self::Unresolved { name, symbol } => {
                write!(f, "{name} strong import {symbol} is unresolved")
            }
            Self::IdentityMissing => write!(f, "nnMain is not defined"),
            Self::IdentityMismatch {
                name,
                offset,
                actual,
                expected,
            } => write!(
                f,
                "{name} +{offset:#x} refers to nnMain as {actual:#x}, not {expected:#x}"
            ),
            Self::IdentityAbsent => write!(f, "no reference to nnMain to check"),
        }
    }
}

impl std::error::Error for LoadError {}
