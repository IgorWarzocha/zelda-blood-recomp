// Format mapping follows runtime/vk_formats.c (LAS Recomp da35b83a, MIT,
// Copyright (c) 2026 Peiikai). Rust port keeps required conversions explicit.
use super::Error;
use vk::graphics::api::{ComponentSwizzle as Swizzle, Format};

#[derive(Clone, Copy, Debug)]
pub struct Block {
    pub bytes: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conversion {
    None,
    Depth24ToFloat,
    Depth24Stencil8ToFloat,
}

#[derive(Clone, Copy, Debug)]
pub struct FormatInfo {
    pub format: Format,
    pub block: Block,
    pub expand_rgb: bool,
    pub alpha_one: bool,
    pub depth: bool,
    pub stencil: bool,
    pub swizzle: [Swizzle; 4],
    pub conversion: Conversion,
}

const ASTC: [(u32, u32); 14] = [
    (4, 4),
    (5, 4),
    (5, 5),
    (6, 5),
    (6, 6),
    (8, 5),
    (8, 6),
    (8, 8),
    (10, 5),
    (10, 6),
    (10, 8),
    (10, 10),
    (12, 10),
    (12, 12),
];

pub fn block_geometry(f: u32) -> Result<Block, Error> {
    if (0x79..=0x94).contains(&f) {
        let (width, height) = ASTC[((f - 0x79) % 14) as usize];
        return Ok(Block {
            bytes: 16,
            width,
            height,
        });
    }
    if (0x41..=0x50).contains(&f) {
        return Ok(Block {
            bytes: if matches!(f, 0x41 | 0x42 | 0x45 | 0x46 | 0x49 | 0x4a) {
                8
            } else {
                16
            },
            width: 4,
            height: 4,
        });
    }
    let bytes = match f {
        0x01..=0x04 | 0x31 | 0x51..=0x52 => 1,
        0x05..=0x09
        | 0x0d..=0x10
        | 0x32
        | 0x39..=0x3c
        | 0x53..=0x54
        | 0x57..=0x58
        | 0x95..=0x98 => 2,
        0x0a..=0x0c
        | 0x11..=0x15
        | 0x25..=0x28
        | 0x33..=0x35
        | 0x37..=0x38
        | 0x3d..=0x40
        | 0x55..=0x56
        | 0x59..=0x5a
        | 0x63..=0x64
        | 0x69..=0x70
        | 0x99..=0x9c => 4,
        0x16..=0x18 | 0x29..=0x2d | 0x36 | 0x5b..=0x5c | 0x65..=0x66 | 0x71..=0x75 => 8,
        0x19..=0x1c | 0x5d..=0x5e => 3,
        0x1d..=0x21 | 0x5f..=0x60 => 6,
        0x22..=0x24 | 0x61..=0x62 => 12,
        0x2e..=0x30 | 0x67..=0x68 | 0x76..=0x78 => 16,
        _ => return Err(Error::Format(f)),
    };
    Ok(Block {
        bytes,
        width: 1,
        height: 1,
    })
}

pub fn format_info(f: u32) -> Result<FormatInfo, Error> {
    let block = block_geometry(f)?;
    if (0x51..=0x68).contains(&f) || matches!(f, 0x6b | 0x6c) {
        return Err(Error::Unsupported(
            "integer storage sampled as float requires shader conversion",
        ));
    }
    let format = match f {
        0x01 => Format::R8_UNORM,
        0x02 => Format::R8_SNORM,
        0x03 => Format::R8_UINT,
        0x04 => Format::R8_SINT,
        0x05 => Format::R16_SFLOAT,
        0x06 => Format::R16_UNORM,
        0x07 => Format::R16_SNORM,
        0x08 => Format::R16_UINT,
        0x09 => Format::R16_SINT,
        0x0a => Format::R32_SFLOAT,
        0x0b => Format::R32_UINT,
        0x0c => Format::R32_SINT,
        0x0d => Format::R8G8_UNORM,
        0x0e => Format::R8G8_SNORM,
        0x0f => Format::R8G8_UINT,
        0x10 => Format::R8G8_SINT,
        0x11 => Format::R16G16_SFLOAT,
        0x12 => Format::R16G16_UNORM,
        0x13 => Format::R16G16_SNORM,
        0x14 => Format::R16G16_UINT,
        0x15 => Format::R16G16_SINT,
        0x16 => Format::R32G32_SFLOAT,
        0x17 => Format::R32G32_UINT,
        0x18 => Format::R32G32_SINT,
        0x19 | 0x25 | 0x6d => Format::R8G8B8A8_UNORM,
        0x1a | 0x26 | 0x6e => Format::R8G8B8A8_SNORM,
        0x1b | 0x27 | 0x6f => Format::R8G8B8A8_UINT,
        0x1c | 0x28 | 0x70 => Format::R8G8B8A8_SINT,
        0x1d | 0x29 | 0x71 => Format::R16G16B16A16_SFLOAT,
        0x1e | 0x2a | 0x72 => Format::R16G16B16A16_UNORM,
        0x1f | 0x2b | 0x73 => Format::R16G16B16A16_SNORM,
        0x20 | 0x2c | 0x74 => Format::R16G16B16A16_UINT,
        0x21 | 0x2d | 0x75 => Format::R16G16B16A16_SINT,
        0x22 | 0x2e | 0x76 => Format::R32G32B32A32_SFLOAT,
        0x23 | 0x2f | 0x77 => Format::R32G32B32A32_UINT,
        0x24 | 0x30 | 0x78 => Format::R32G32B32A32_SINT,
        0x31 => Format::S8_UINT,
        0x32 => Format::D16_UNORM,
        0x33 | 0x34 => Format::D32_SFLOAT,
        0x35 | 0x36 => Format::D32_SFLOAT_S8_UINT,
        0x37 | 0x38 => Format::R8G8B8A8_SRGB,
        0x39 => Format::A4B4G4R4_UNORM_PACK16,
        0x3a | 0x3b | 0x96 | 0x97 => Format::A1R5G5B5_UNORM_PACK16,
        0x3c => Format::B5G6R5_UNORM_PACK16,
        0x3d => Format::A2B10G10R10_UNORM_PACK32,
        0x3e => Format::A2B10G10R10_UINT_PACK32,
        0x3f => Format::B10G11R11_UFLOAT_PACK32,
        0x40 => Format::E5B9G9R9_UFLOAT_PACK32,
        0x41 => Format::BC1_RGB_UNORM_BLOCK,
        0x42 => Format::BC1_RGBA_UNORM_BLOCK,
        0x43 => Format::BC2_UNORM_BLOCK,
        0x44 => Format::BC3_UNORM_BLOCK,
        0x45 => Format::BC1_RGB_SRGB_BLOCK,
        0x46 => Format::BC1_RGBA_SRGB_BLOCK,
        0x47 => Format::BC2_SRGB_BLOCK,
        0x48 => Format::BC3_SRGB_BLOCK,
        0x49 => Format::BC4_UNORM_BLOCK,
        0x4a => Format::BC4_SNORM_BLOCK,
        0x4b => Format::BC5_UNORM_BLOCK,
        0x4c => Format::BC5_SNORM_BLOCK,
        0x4d => Format::BC7_UNORM_BLOCK,
        0x4e => Format::BC7_SRGB_BLOCK,
        0x4f => Format::BC6H_SFLOAT_BLOCK,
        0x50 => Format::BC6H_UFLOAT_BLOCK,
        0x69 => Format::A2B10G10R10_SNORM_PACK32,
        0x6a => Format::A2B10G10R10_SINT_PACK32,
        0x79..=0x94 => {
            let i = ((f - 0x79) % 14) as usize;
            // Vulkan's ASTC UNORM/SRGB pairs follow the same block-size order.
            Format::from_raw(
                Format::ASTC_4X4_UNORM_BLOCK.as_raw() + 2 * i as i32 + i32::from(f >= 0x87),
            )
        }
        0x95 => Format::R5G6B5_UNORM_PACK16,
        0x98 => Format::R5G5B5A1_UNORM_PACK16,
        0x99 | 0x9a => Format::B8G8R8A8_UNORM,
        0x9b | 0x9c => Format::B8G8R8A8_SRGB,
        _ => return Err(Error::Format(f)),
    };
    let swizzle = if matches!(f, 0x3a | 0x3b) {
        [Swizzle::B, Swizzle::G, Swizzle::R, Swizzle::A]
    } else {
        [Swizzle::R, Swizzle::G, Swizzle::B, Swizzle::A]
    };
    Ok(FormatInfo {
        format,
        block,
        expand_rgb: (0x19..=0x24).contains(&f),
        alpha_one: f == 0x37 || f == 0x3a || (0x6d..=0x78).contains(&f) || f == 0x96,
        depth: (0x32..=0x36).contains(&f),
        stencil: matches!(f, 0x31 | 0x35 | 0x36),
        swizzle,
        conversion: match f {
            0x33 => Conversion::Depth24ToFloat,
            0x35 => Conversion::Depth24Stencil8ToFloat,
            _ => Conversion::None,
        },
    })
}
