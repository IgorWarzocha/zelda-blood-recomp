//! Exact native mip/layer planes under one shared selected-capture budget.
use crate::native::{Error, provenance::ImageIdentity, replay::Executor, texture_layout};
use std::ops::Range;
use vk::graphics::api as v;

pub(in crate::native) const RAW_BUDGET: u64 = 64 * 1024 * 1024;
pub(super) const IMAGE_LIMIT: usize = 8;
pub(super) const PLANE_LIMIT: usize = 256;

#[derive(Clone, Copy, Debug)]
pub(super) enum InputPolicy {
    ColorOnly,
    OperationSampled,
}

pub(in crate::native) struct View {
    levels: Range<u32>,
    layers: Range<u32>,
    extent: [u32; 2],
    block: texture_layout::Block,
    encoding: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::native) struct Plane {
    pub level: u32,
    pub layer: u32,
    pub width: u32,
    pub height: u32,
    pub block: texture_layout::Block,
    pub encoding: &'static str,
    pub bytes: u64,
}

pub(in crate::native) fn view(texture: &ImageIdentity) -> Result<View, Error> {
    sampled_view(texture, InputPolicy::ColorOnly)
}

pub(super) fn sampled_view(texture: &ImageIdentity, policy: InputPolicy) -> Result<View, Error> {
    let desc = texture.description;
    let view = texture.native_view;
    let info = texture_layout::format_info(desc.format)
        .map_err(|e| Error::FrameDump(format!("selected input format: {e:?}")))?;
    let color = view.aspect == v::ImageAspectFlags::COLOR && !info.depth && !info.stencil;
    let depth = matches!(policy, InputPolicy::OperationSampled)
        && matches!(desc.target, 1 | 4)
        && info.format == v::Format::D32_SFLOAT
        && texture.native_format == v::Format::D32_SFLOAT
        && view.format == v::Format::D32_SFLOAT
        && view.aspect == v::ImageAspectFlags::DEPTH
        && info.depth
        && !info.stencil;
    if !matches!(desc.target, 1 | 4 | 7)
        || desc.samples > 1
        || !matches!(
            view.kind,
            v::ImageViewType::TYPE_2D | v::ImageViewType::TYPE_2D_ARRAY
        )
        || !(color || depth)
        || info.conversion != texture_layout::Conversion::None
    {
        let reason = match policy {
            InputPolicy::ColorOnly => {
                "selected view requires single-sample 2D or 2D-array native color planes"
            }
            InputPolicy::OperationSampled => {
                "operation input requires single-sample 2D or 2D-array native color or exact D32 depth planes"
            }
        };
        return Err(Error::FrameDump(reason.into()));
    }
    let layers = if desc.target == 4 {
        desc.depth.max(1)
    } else {
        1
    };
    let end_level = view
        .base_level
        .checked_add(view.levels)
        .ok_or(Error::Argument)?;
    let end_layer = view
        .base_layer
        .checked_add(view.layers)
        .ok_or(Error::Argument)?;
    if view.levels == 0
        || view.layers == 0
        || end_level > desc.level_count()
        || end_layer > layers
        || desc.width == 0
        || desc.height == 0
    {
        return Err(Error::FrameDump(
            "selected native view subresource range is invalid".into(),
        ));
    }
    // Readback copies native image storage. ASTC images have already been
    // decoded by the upload path, so they must never be labelled ASTC blocks.
    let (block, encoding) = if depth {
        (info.block, "native_d32_sfloat_depth")
    } else if (0x79..=0x94).contains(&desc.format) {
        if !matches!(
            texture.native_format,
            v::Format::R8G8B8A8_UNORM | v::Format::R8G8B8A8_SRGB
        ) {
            return Err(Error::FrameDump(
                "selected ASTC native representation is unknown".into(),
            ));
        }
        (
            texture_layout::Block {
                width: 1,
                height: 1,
                bytes: 4,
            },
            "native_astc_decoded_pixels",
        )
    } else if info.expand_rgb {
        (
            texture_layout::Block {
                bytes: info.block.bytes / 3 * 4,
                ..info.block
            },
            "native_rgb_expanded_pixels",
        )
    } else {
        (info.block, "native_storage_blocks")
    };
    if block.width == 0 || block.height == 0 || block.bytes == 0 {
        return Err(Error::Argument);
    }
    Ok(View {
        levels: view.base_level..end_level,
        layers: view.base_layer..end_layer,
        extent: [desc.width, desc.height],
        block,
        encoding,
    })
}

impl View {
    pub(in crate::native) fn count(&self) -> u64 {
        u64::from(self.levels.end - self.levels.start)
            * u64::from(self.layers.end - self.layers.start)
    }

    pub(in crate::native) fn planes(&self) -> impl Iterator<Item = Result<Plane, Error>> + '_ {
        self.levels.clone().flat_map(move |level| {
            self.layers
                .clone()
                .map(move |layer| self.plane(level, layer))
        })
    }

    pub(in crate::native) fn plane(&self, level: u32, layer: u32) -> Result<Plane, Error> {
        if !self.levels.contains(&level) || !self.layers.contains(&layer) {
            return Err(Error::FrameDump(
                "readback plane is outside the bound view".into(),
            ));
        }
        let width = self.extent[0].checked_shr(level).unwrap_or(0).max(1);
        let height = self.extent[1].checked_shr(level).unwrap_or(0).max(1);
        let bytes = u64::from(width.div_ceil(self.block.width))
            .checked_mul(u64::from(height.div_ceil(self.block.height)))
            .and_then(|n| n.checked_mul(u64::from(self.block.bytes)))
            .ok_or(Error::Argument)?;
        Ok(Plane {
            level,
            layer,
            width,
            height,
            block: self.block,
            encoding: self.encoding,
            bytes,
        })
    }
}

pub(super) fn read(
    renderer: &mut Executor,
    texture: &ImageIdentity,
    plane: Plane,
) -> Result<Vec<u8>, Error> {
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
    let bytes = renderer.download_capture_input(texture.image, plane.level, plane.layer)?;
    if bytes.len() as u64 != plane.bytes
        || renderer.capture_image_generation(texture.image)? != expected
    {
        return Err(Error::FrameDump(
            "input readback size or immutable generation changed".into(),
        ));
    }
    Ok(bytes)
}
