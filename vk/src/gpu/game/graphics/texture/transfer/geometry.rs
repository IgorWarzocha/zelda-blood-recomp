//! Validated image geometry shared by single-buffer and partitioned copies.
use super::super::super::upload::aspect_block;
use super::{Error, GameRenderer, vk};

pub(super) struct Geometry {
    pub handle: vk::Image,
    pub block: (u32, u32, u32),
    pub row_bytes: u64,
    pub row_pitch: u64,
    pub rows: u64,
    pub image_pitch: u64,
    pub slices: u64,
    pub size: u64,
    pub full: bool,
    pub volume: bool,
    initialized: bool,
}

impl Geometry {
    pub(super) fn new(
        renderer: &GameRenderer,
        image: u64,
        region: vk::BufferImageCopy,
    ) -> Result<Self, Error> {
        let texture = renderer.graphics.images.get(&image).ok_or(Error::Missing)?;
        // Multisample storage uses the explicit per-sample plane transfer API.
        if texture.samples != vk::SampleCountFlags::TYPE_1 {
            return Err(Error::Unsupported);
        }
        let sub = region.image_subresource;
        let e = region.image_extent;
        let o = region.image_offset;
        // Depth/stencil copies select exactly one separately packed aspect.
        if !texture.aspect.contains(sub.aspect_mask)
            || !matches!(
                sub.aspect_mask,
                vk::ImageAspectFlags::COLOR
                    | vk::ImageAspectFlags::DEPTH
                    | vk::ImageAspectFlags::STENCIL
            )
        {
            return Err(Error::Unsupported);
        }
        if sub.mip_level >= texture.levels
            || sub.layer_count == 0
            || sub
                .base_array_layer
                .checked_add(sub.layer_count)
                .is_none_or(|end| end > texture.layers)
        {
            return Err(Error::Memory);
        }
        let mip = vk::Extent3D {
            width: (texture.extent.width >> sub.mip_level).max(1),
            height: (texture.extent.height >> sub.mip_level).max(1),
            depth: (texture.extent.depth >> sub.mip_level).max(1),
        };
        let (bw, bh, bytes) = aspect_block(texture.format, sub.aspect_mask)?;
        let row_length = if region.buffer_row_length == 0 {
            e.width
        } else {
            region.buffer_row_length
        };
        let image_height = if region.buffer_image_height == 0 {
            e.height
        } else {
            region.buffer_image_height
        };
        if o.x < 0
            || o.y < 0
            || o.z < 0
            || e.width == 0
            || e.height == 0
            || e.depth == 0
            || (o.x as u32)
                .checked_add(e.width)
                .is_none_or(|end| end > mip.width)
            || (o.y as u32)
                .checked_add(e.height)
                .is_none_or(|end| end > mip.height)
            || (o.z as u32)
                .checked_add(e.depth)
                .is_none_or(|end| end > mip.depth)
            || o.x as u32 % bw != 0
            || o.y as u32 % bh != 0
            || (e.width % bw != 0 && o.x as u32 + e.width != mip.width)
            || (e.height % bh != 0 && o.y as u32 + e.height != mip.height)
            || region.buffer_offset % u64::from(bytes.max(4)) != 0
            || row_length < e.width
            || image_height < e.height
            || (region.buffer_row_length != 0 && row_length % bw != 0)
            || (region.buffer_image_height != 0 && image_height % bh != 0)
            || (texture.kind == vk::ImageType::TYPE_3D
                && (sub.base_array_layer != 0 || sub.layer_count != 1))
        {
            return Err(Error::Memory);
        }
        let row_bytes = u64::from(e.width.div_ceil(bw)) * u64::from(bytes);
        let row_pitch = u64::from(row_length.div_ceil(bw)) * u64::from(bytes);
        let rows = u64::from(e.height.div_ceil(bh));
        let image_pitch = row_pitch
            .checked_mul(u64::from(image_height.div_ceil(bh)))
            .ok_or(Error::Memory)?;
        let slices = u64::from(e.depth) * u64::from(sub.layer_count);
        let size = (slices - 1)
            .checked_mul(image_pitch)
            .and_then(|n| {
                (rows - 1)
                    .checked_mul(row_pitch)
                    .and_then(|r| n.checked_add(r))
            })
            .and_then(|n| n.checked_add(row_bytes))
            .ok_or(Error::Memory)?;
        let full = o == vk::Offset3D::default() && e == mip;
        let initialized =
            (sub.base_array_layer..sub.base_array_layer + sub.layer_count).all(|layer| {
                texture.initialized[(layer * texture.levels + sub.mip_level) as usize]
                    .contains(sub.aspect_mask)
            });
        Ok(Self {
            handle: texture.handle,
            block: (bw, bh, bytes),
            row_bytes,
            row_pitch,
            rows,
            image_pitch,
            slices,
            size,
            full,
            volume: texture.kind == vk::ImageType::TYPE_3D,
            initialized,
        })
    }

    pub(super) fn require_initialized(&self, to_texture: bool) -> Result<(), Error> {
        if (!to_texture || !self.full) && !self.initialized {
            return Err(Error::Phase);
        }
        Ok(())
    }
}
