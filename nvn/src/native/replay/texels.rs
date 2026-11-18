//! Byte conversion at the guest/Vulkan storage boundary. Tiling stays owned
//! by texture_layout; no host-generated pictures enter this path.
use super::Error;
use crate::native::texture_layout::{Conversion, FormatInfo};
use std::borrow::Cow;

pub(super) fn split_depth_stencil(
    info: FormatInfo,
    bytes: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let stride = usize::try_from(info.block.bytes).map_err(|_| Error::Argument)?;
    if !matches!(stride, 4 | 8) || bytes.len() % stride != 0 {
        return Err(Error::Argument);
    }
    let mut depth = Vec::with_capacity(bytes.len() / stride * 4);
    let mut stencil = Vec::with_capacity(bytes.len() / stride);
    for pixel in bytes.chunks_exact(stride) {
        if info.conversion == Conversion::Depth24Stencil8ToFloat {
            let value = u32::from_le_bytes(pixel[..4].try_into().unwrap());
            depth.extend_from_slice(&((value & 0xff_ffff) as f32 / 16_777_215.).to_le_bytes());
            stencil.push((value >> 24) as u8);
        } else {
            depth.extend_from_slice(&pixel[..4]);
            stencil.push(pixel[4]);
        }
    }
    Ok((depth, stencil))
}

pub(super) fn join_depth_stencil(
    info: FormatInfo,
    depth: &[u8],
    stencil: &[u8],
) -> Result<Vec<u8>, Error> {
    if depth.len() != stencil.len() * 4 {
        return Err(Error::Argument);
    }
    let stride = usize::try_from(info.block.bytes).map_err(|_| Error::Argument)?;
    let mut bytes = vec![0; stencil.len() * stride];
    for ((pixel, depth), &stencil) in bytes
        .chunks_exact_mut(stride)
        .zip(depth.chunks_exact(4))
        .zip(stencil)
    {
        if info.conversion == Conversion::Depth24Stencil8ToFloat {
            let value = (f32::from_le_bytes(depth.try_into().unwrap()).clamp(0., 1.) * 16_777_215.)
                .round() as u32;
            pixel.copy_from_slice(&(value | u32::from(stencil) << 24).to_le_bytes());
        } else {
            pixel[..4].copy_from_slice(depth);
            pixel[4] = stencil;
        }
    }
    Ok(bytes)
}

pub(super) fn upload(info: FormatInfo, bytes: Vec<u8>) -> Result<Vec<u8>, Error> {
    match info.conversion {
        Conversion::Depth24ToFloat => Ok(bytes
            .chunks_exact(4)
            .flat_map(|pixel| {
                let value = u32::from_le_bytes(pixel.try_into().unwrap()) & 0xff_ffff;
                (value as f32 / 16_777_215.).to_le_bytes()
            })
            .collect()),
        Conversion::Depth24Stencil8ToFloat => Err(Error::Unsupported(
            "packed depth/stencil upload requires separate aspect copies".into(),
        )),
        Conversion::None if info.expand_rgb => {
            let component = usize::try_from(info.block.bytes / 3).map_err(|_| Error::Argument)?;
            if component == 0 {
                return Err(Error::Argument);
            }
            let mut result = Vec::with_capacity(bytes.len() / (component * 3) * component * 4);
            for pixel in bytes.chunks_exact(component * 3) {
                result.extend_from_slice(pixel);
                let alpha: u32 = match info.format {
                    vk::graphics::api::Format::R8G8B8A8_UNORM => 0xff,
                    vk::graphics::api::Format::R8G8B8A8_SNORM => 0x7f,
                    vk::graphics::api::Format::R16G16B16A16_UNORM => 0xffff,
                    vk::graphics::api::Format::R16G16B16A16_SNORM => 0x7fff,
                    vk::graphics::api::Format::R16G16B16A16_SFLOAT => 0x3c00,
                    vk::graphics::api::Format::R32G32B32A32_SFLOAT => 1f32.to_bits(),
                    _ => 1,
                };
                result.extend_from_slice(&alpha.to_le_bytes()[..component]);
            }
            Ok(result)
        }
        Conversion::None => Ok(bytes),
    }
}

pub(super) fn download(info: FormatInfo, bytes: &[u8]) -> Result<Cow<'_, [u8]>, Error> {
    match info.conversion {
        Conversion::Depth24ToFloat => Ok(Cow::Owned(
            bytes
                .chunks_exact(4)
                .flat_map(|pixel| {
                    let value = f32::from_le_bytes(pixel.try_into().unwrap());
                    ((value.clamp(0., 1.) * 16_777_215.).round() as u32).to_le_bytes()
                })
                .collect(),
        )),
        Conversion::Depth24Stencil8ToFloat => Err(Error::Unsupported(
            "packed depth/stencil download requires separate aspect copies".into(),
        )),
        Conversion::None if info.expand_rgb => {
            let component = usize::try_from(info.block.bytes / 3).map_err(|_| Error::Argument)?;
            Ok(Cow::Owned(
                bytes
                    .chunks_exact(component * 4)
                    .flat_map(|pixel| pixel[..component * 3].iter().copied())
                    .collect(),
            ))
        }
        Conversion::None => Ok(Cow::Borrowed(bytes)),
    }
}
