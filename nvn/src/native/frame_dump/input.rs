//! Exact unchanged input texels under one shared selected-capture budget.
use crate::native::{Error, provenance::ImageIdentity, replay::Executor, texture_layout};

pub(in crate::native) const RAW_BUDGET: u64 = 64 * 1024 * 1024;

pub(in crate::native) fn byte_size(texture: &ImageIdentity) -> Result<u64, Error> {
    let desc = texture.description;
    let info = texture_layout::format_info(desc.format)
        .map_err(|e| Error::FrameDump(format!("selected input format: {e:?}")))?;
    if desc.target != 1
        || desc.depth != 1
        || desc.levels != 1
        || desc.samples > 1
        || info.block.width == 0
        || info.block.height == 0
        || info.expand_rgb
        || info.depth
        || info.stencil
        || info.conversion != texture_layout::Conversion::None
    {
        return Err(Error::FrameDump(
            "selected input requires unconverted single-sample 2D mip-zero storage blocks".into(),
        ));
    }
    let bytes = u64::from(desc.width.div_ceil(info.block.width))
        .checked_mul(u64::from(desc.height.div_ceil(info.block.height)))
        .and_then(|n| n.checked_mul(u64::from(info.block.bytes)))
        .ok_or(Error::Argument)?;
    if bytes > RAW_BUDGET {
        return Err(Error::FrameDump(format!(
            "selected input needs {bytes} bytes, shared capture budget={RAW_BUDGET}"
        )));
    }
    Ok(bytes)
}

pub(super) fn read(
    renderer: &mut Executor,
    texture: &ImageIdentity,
) -> Result<(Vec<u8>, texture_layout::Block), Error> {
    let expected = texture
        .write_generation
        .ok_or_else(|| Error::FrameDump("input write generation unavailable at draw".into()))?;
    let current = renderer.capture_image_generation(texture.image)?;
    if current != expected {
        return Err(Error::FrameDump(format!(
            "input changed after draw: image={} expected_generation={expected} current_generation={current}",
            texture.image
        )));
    }
    let size = byte_size(texture)?;
    let bytes = renderer.download_capture_input(texture.image)?;
    if bytes.len() as u64 != size || renderer.capture_image_generation(texture.image)? != expected {
        return Err(Error::FrameDump(
            "input readback size or immutable generation changed".into(),
        ));
    }
    let info = texture_layout::format_info(texture.description.format)
        .map_err(|e| Error::FrameDump(format!("selected input format: {e:?}")))?;
    Ok((bytes, info.block))
}
