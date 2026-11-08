//! Buffer and texture copies, clears, and barriers.

use super::{GuestAddr, TextureSerial, TextureView};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyRegion {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyBuffer {
    pub src: GuestAddr,
    pub dst: GuestAddr,
    pub size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateUniform {
    pub dst: GuestAddr,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Barrier {
    pub bits: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyBufferToTexture {
    pub source: GuestAddr,
    pub texture: TextureSerial,
    pub view: Option<TextureView>,
    pub region: CopyRegion,
    pub flags: i32,
}

/// Same payload shape as buffer-to-texture. `destination` is the buffer address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyTextureToBuffer {
    pub texture: TextureSerial,
    pub view: Option<TextureView>,
    pub region: CopyRegion,
    pub destination: GuestAddr,
    pub flags: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyStride {
    pub stride: i64,
    pub image: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlendColor {
    pub rgba: [f32; 4],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyTexture {
    pub src: TextureSerial,
    pub dst: TextureSerial,
    pub src_view: Option<TextureView>,
    pub dst_view: Option<TextureView>,
    pub src_region: CopyRegion,
    pub dst_region: CopyRegion,
    pub flags: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClearTexel {
    Float([f32; 4]),
    Uint([u32; 4]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClearTexture {
    pub texture: TextureSerial,
    pub view: Option<TextureView>,
    pub region: CopyRegion,
    pub mask: i32,
    pub color: ClearTexel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClearBuffer {
    pub address: GuestAddr,
    pub size: u64,
    pub value: u32,
}
