//! Diagnostic sampling of an owned, actual RGBA present source.
use super::*;

impl GameRenderer {
    /// 8x8 pixel centres from the crop, with a 256-byte physical readback.
    pub fn download_rgba8_grid(
        &mut self,
        id: u64,
        crop: [i32; 4],
    ) -> Result<(Vec<u8>, [u32; 2]), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let image = self.graphics.images.get(&id).ok_or(Error::Missing)?;
        if image.aspect != vk::ImageAspectFlags::COLOR
            || image.layers != 1
            || image.extent.depth != 1
            || image.samples != vk::SampleCountFlags::TYPE_1
            || !image.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
            || !matches!(
                image.format,
                vk::Format::R8G8B8A8_UNORM
                    | vk::Format::R8G8B8A8_SRGB
                    | vk::Format::B8G8R8A8_UNORM
                    | vk::Format::B8G8R8A8_SRGB
            )
        {
            return Err(Error::Unsupported);
        }
        let [x, y, width, height] =
            crop.map(|value| u32::try_from(value).map_err(|_| Error::Memory));
        let (x, y, width, height) = (x?, y?, width?, height?);
        let dimensions = [image.extent.width, image.extent.height];
        if width == 0
            || height == 0
            || x.checked_add(width).is_none_or(|end| end > dimensions[0])
            || y.checked_add(height).is_none_or(|end| end > dimensions[1])
        {
            return Err(Error::Memory);
        }
        let source = image.handle;
        let bgra = matches!(
            image.format,
            vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB
        );
        let mut regions = Vec::with_capacity(64);
        for row in 0..8u64 {
            for column in 0..8u64 {
                regions.push(
                    vk::BufferImageCopy::default()
                        .buffer_offset((row * 8 + column) * 4)
                        .image_offset(vk::Offset3D {
                            x: (u64::from(x) + (2 * column + 1) * u64::from(width) / 16) as i32,
                            y: (u64::from(y) + (2 * row + 1) * u64::from(height) / 16) as i32,
                            z: 0,
                        })
                        .image_extent(vk::Extent3D {
                            width: 1,
                            height: 1,
                            depth: 1,
                        })
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .layer_count(1),
                        ),
                );
            }
        }
        let staging = self.pooled_buffer(Kind::Readback, 256)?;
        let result = (|| {
            let command = self.begin_graphics()?;
            self.order_accesses(
                command,
                vec![self.texture_access(id, vk::PipelineStageFlags2::COPY, false)],
            );
            unsafe {
                self.logical.device.cmd_copy_image_to_buffer(
                    command,
                    source,
                    vk::ImageLayout::GENERAL,
                    staging.buffer,
                    &regions,
                );
            }
            publish_readback(&self.logical.device, command, staging.buffer, 256);
            self.finish_graphics()?;
            self.wait_last_submission()?;
            let mut bytes = staging.bytes_range(&self.logical.device, 0, 256)?;
            if bgra {
                for pixel in bytes.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
            }
            Ok((bytes, dimensions))
        })();
        self.defer_buffer_recycle(Kind::Readback, staging);
        result
    }
}
