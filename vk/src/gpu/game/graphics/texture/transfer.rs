//! Resident pitched image/buffer copies in the ordinary graphics stream.
use super::super::upload::aspect_block;
use super::GameRenderer;
use crate::Error;
use ash::vk;

impl GameRenderer {
    /// The caller owns buffer packing and guest alias transitions. This method
    /// records dependencies, not host completion; normal resource retirement
    /// keeps both allocations alive through physical completion.
    pub fn copy_texture_buffer(
        &mut self,
        image: u64,
        buffer: u64,
        region: vk::BufferImageCopy,
        to_texture: bool,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let texture = self.graphics.images.get(&image).ok_or(Error::Missing)?;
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
        let target = self.buffers.get(&buffer).ok_or(Error::Missing)?;
        if region
            .buffer_offset
            .checked_add(size)
            .is_none_or(|end| end > target.size)
        {
            return Err(Error::Memory);
        }
        let full = o == vk::Offset3D::default() && e == mip;
        // Partial writes must preserve initialized texels outside the region.
        // A source read must never manufacture initialized contents either.
        if (!to_texture || !full)
            && (sub.base_array_layer..sub.base_array_layer + sub.layer_count).any(|layer| {
                !texture.initialized[(layer * texture.levels + sub.mip_level) as usize]
                    .contains(sub.aspect_mask)
            })
        {
            return Err(Error::Phase);
        }
        let (handle, storage) = (texture.handle, target.buffer);
        let command = self.begin_graphics()?;
        // Bounds cover the pitched footprint, but publication must cover only
        // actual texels. Uploading holes can overwrite earlier resident writes.
        if row_pitch == row_bytes && image_pitch == row_bytes * rows {
            self.note_buffer_ranges([(buffer, region.buffer_offset, size)])?;
        } else {
            self.note_buffer_ranges((0..slices).flat_map(|slice| {
                (0..rows).map(move |row| {
                    (
                        buffer,
                        region.buffer_offset + slice * image_pitch + row * row_pitch,
                        row_bytes,
                    )
                })
            }))?;
        }
        self.order_accesses(
            command,
            vec![
                self.texture_access(image, vk::PipelineStageFlags2::COPY, to_texture),
                self.buffer_range_access(
                    buffer,
                    region.buffer_offset,
                    size,
                    vk::PipelineStageFlags2::COPY,
                    !to_texture,
                ),
            ],
        );
        unsafe {
            if to_texture {
                self.logical.device.cmd_copy_buffer_to_image(
                    command,
                    storage,
                    handle,
                    vk::ImageLayout::GENERAL,
                    &[region],
                );
            } else {
                self.logical.device.cmd_copy_image_to_buffer(
                    command,
                    handle,
                    vk::ImageLayout::GENERAL,
                    storage,
                    &[region],
                );
            }
        }
        self.finish_graphics()?;
        if to_texture {
            self.note_texture_write(image)?;
        }
        if to_texture && full {
            let texture = self.graphics.images.get_mut(&image).ok_or(Error::Missing)?;
            for layer in sub.base_array_layer..sub.base_array_layer + sub.layer_count {
                texture.initialized[(layer * texture.levels + sub.mip_level) as usize] |=
                    sub.aspect_mask;
            }
        }
        Ok(())
    }
}
