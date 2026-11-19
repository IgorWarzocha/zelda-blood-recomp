//! Identical guest storage conversions for CPU snapshots and resident GPU inputs.
use super::*;

pub(super) struct Part {
    pub level: u32,
    pub layer: u32,
    pub extent: v::Extent3D,
    pub aspect: v::ImageAspectFlags,
    pub detile: g::TextureDetile,
}

pub(super) fn aspects(info: layout::FormatInfo) -> &'static [v::ImageAspectFlags] {
    if info.depth && info.stencil {
        &[v::ImageAspectFlags::DEPTH, v::ImageAspectFlags::STENCIL]
    } else if info.depth {
        &[v::ImageAspectFlags::DEPTH]
    } else if info.stencil {
        &[v::ImageAspectFlags::STENCIL]
    } else {
        &[v::ImageAspectFlags::COLOR]
    }
}

pub(super) fn parameters(
    desc: layout::TexDesc,
    geometry: layout::LevelGeometry,
    info: layout::FormatInfo,
    aspect: v::ImageAspectFlags,
) -> Result<g::TextureDetile, Error> {
    let mut p = g::TextureDetile {
        base: geometry.base,
        row_bytes: geometry.row_bytes,
        rows: geometry.rows,
        slices: geometry.slices,
        tile_h: geometry.tile_h,
        tile_d: geometry.tile_d,
        stride: if desc.is_linear() {
            layout::linear_stride(&desc).map_err(texture_error)?
        } else {
            0
        },
        mode: 0,
        component: 0,
        alpha: 0,
        pixel_bytes: info.block.bytes,
        output_row: geometry.row_bytes,
    };
    if info.depth && info.stencil {
        p.mode = if aspect == v::ImageAspectFlags::STENCIL {
            4
        } else if info.conversion == layout::Conversion::Depth24Stencil8ToFloat {
            2
        } else {
            3
        };
        p.output_row = geometry.row_bytes / info.block.bytes
            * if aspect == v::ImageAspectFlags::STENCIL {
                1
            } else {
                4
            };
    } else if info.conversion == layout::Conversion::Depth24ToFloat {
        p.mode = 2;
    } else if info.expand_rgb {
        p.mode = 1;
        p.component = info.block.bytes / 3;
        p.output_row = geometry.row_bytes / 3 * 4;
        p.alpha = match info.format {
            v::Format::R8G8B8A8_UNORM => 0xff,
            v::Format::R8G8B8A8_SNORM => 0x7f,
            v::Format::R16G16B16A16_UNORM => 0xffff,
            v::Format::R16G16B16A16_SNORM => 0x7fff,
            v::Format::R16G16B16A16_SFLOAT => 0x3c00,
            v::Format::R32G32B32A32_SFLOAT => 1f32.to_bits(),
            _ => 1,
        };
    }
    Ok(p)
}
