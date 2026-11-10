//! Resident, tightly packed image/buffer copies in the ordinary graphics stream.
use super::super::{command::memory_barrier, upload::aspect_block};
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
        let sub = region.image_subresource;
        let e = region.image_extent;
        let o = region.image_offset;
        // Packed colour blocks have the same byte representation in both
        // directions. Combined depth/stencil requires a separate packing path.
        if texture.aspect != vk::ImageAspectFlags::COLOR
            || sub.aspect_mask != vk::ImageAspectFlags::COLOR
            || region.buffer_row_length != 0
            || region.buffer_image_height != 0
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
            || (texture.kind == vk::ImageType::TYPE_3D
                && (sub.base_array_layer != 0 || sub.layer_count != 1))
        {
            return Err(Error::Memory);
        }
        let size = u64::from(e.width.div_ceil(bw))
            .checked_mul(u64::from(e.height.div_ceil(bh)))
            .and_then(|n| n.checked_mul(u64::from(e.depth)))
            .and_then(|n| n.checked_mul(u64::from(sub.layer_count)))
            .and_then(|n| n.checked_mul(u64::from(bytes)))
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
        self.note_buffer_ranges([(buffer, region.buffer_offset, size)])?;
        memory_barrier(&self.logical.device, command);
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
        memory_barrier(&self.logical.device, command);
        self.finish_graphics()?;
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
