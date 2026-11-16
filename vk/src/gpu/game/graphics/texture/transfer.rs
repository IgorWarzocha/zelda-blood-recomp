//! Resident pitched image/buffer copies in the ordinary graphics stream.
use super::GameRenderer;
use crate::Error;
use ash::vk;
use geometry::Geometry;
mod geometry;
mod parts;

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
        let geometry = Geometry::new(self, image, region)?;
        let target = self.buffers.get(&buffer).ok_or(Error::Missing)?;
        if region
            .buffer_offset
            .checked_add(geometry.size)
            .is_none_or(|end| end > target.size)
        {
            return Err(Error::Memory);
        }
        // Keep source bounds before the original initialization error boundary.
        geometry.require_initialized(to_texture)?;
        let storage = target.buffer;
        let command = self.begin_graphics()?;
        // Bounds cover the pitched footprint, but publication covers only texels.
        if geometry.row_pitch == geometry.row_bytes
            && geometry.image_pitch == geometry.row_bytes * geometry.rows
        {
            self.note_buffer_ranges([(buffer, region.buffer_offset, geometry.size)])?;
        } else {
            self.note_buffer_ranges((0..geometry.slices).flat_map(|slice| {
                let geometry = &geometry;
                (0..geometry.rows).map(move |row| {
                    (
                        buffer,
                        region.buffer_offset
                            + slice * geometry.image_pitch
                            + row * geometry.row_pitch,
                        geometry.row_bytes,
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
                    geometry.size,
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
                    geometry.handle,
                    vk::ImageLayout::GENERAL,
                    &[region],
                );
            } else {
                self.logical.device.cmd_copy_image_to_buffer(
                    command,
                    geometry.handle,
                    vk::ImageLayout::GENERAL,
                    storage,
                    &[region],
                );
            }
        }
        self.finish_texture_transfer(image, region, geometry.full, to_texture)
    }

    fn finish_texture_transfer(
        &mut self,
        image: u64,
        region: vk::BufferImageCopy,
        full: bool,
        to_texture: bool,
    ) -> Result<(), Error> {
        self.finish_graphics()?;
        if to_texture {
            self.note_texture_write(image)?;
        }
        if to_texture && full {
            let sub = region.image_subresource;
            let texture = self.graphics.images.get_mut(&image).ok_or(Error::Missing)?;
            for layer in sub.base_array_layer..sub.base_array_layer + sub.layer_count {
                texture.initialized[(layer * texture.levels + sub.mip_level) as usize] |=
                    sub.aspect_mask;
            }
        }
        Ok(())
    }
}
