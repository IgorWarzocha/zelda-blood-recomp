//! Checked Rust port of the reference NVN layout and Switch 2 detiler.
//! Layout derives from deko3d/MacNativeGames; see LICENSE.layout.
mod copy;
mod format;
mod storage;

pub use copy::{block_linear_offset, detile, retile, retile_ranges};
pub use format::{Block, Conversion, FormatInfo, block_geometry, format_info};
pub use storage::{layout, level_geometry, level_offset, linear_stride};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct TexDesc {
    pub target: u32,
    pub format: u32,
    pub flags: u32,
    pub samples: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub levels: u32,
    pub stride: u32,
    /// Zero: automatic. Otherwise packaged layout byte + 1, as in nvn_tex.c.
    /// Encoded 0xff cannot be represented by this reference's u8 sentinel.
    pub packaged: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub size: u64,
    pub layer_size: u64,
    pub alignment: u64,
    pub layers: u32,
    pub tile_h: u32,
    pub tile_d: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct LevelGeometry {
    pub row_bytes: u32,
    pub rows: u32,
    pub slices: u32,
    pub base: u64,
    pub tile_h: u32,
    pub tile_d: u32,
    pub block: Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Format(u32),
    Unsupported(&'static str),
    Invalid(&'static str),
    Overflow,
    Bounds,
}

impl TexDesc {
    pub fn is_linear(&self) -> bool {
        self.flags & 0x50 != 0
    }
    pub fn level_count(&self) -> u32 {
        self.levels.max(1)
    }
}

fn add(a: u64, b: u64) -> Result<u64, Error> {
    a.checked_add(b).ok_or(Error::Overflow)
}
fn mul(a: u64, b: u64) -> Result<u64, Error> {
    a.checked_mul(b).ok_or(Error::Overflow)
}
fn align(a: u64, b: u64) -> Result<u64, Error> {
    Ok(add(a, b - 1)? & !(b - 1))
}
fn narrow(a: u64) -> Result<u32, Error> {
    a.try_into().map_err(|_| Error::Overflow)
}
fn mip(a: u32, l: u32) -> u32 {
    a.checked_shr(l).unwrap_or(0).max(1)
}
fn blocks(a: u32, b: u32) -> u32 {
    a / b + u32::from(a % b != 0)
}
