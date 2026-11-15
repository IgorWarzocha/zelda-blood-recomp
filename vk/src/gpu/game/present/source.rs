//! Preserve the queued guest image before later rendering may reuse its bytes.
use super::*;
use crate::gpu::game::graphics::TextureSpec;

impl GameRenderer {
    pub fn capture_present_source(&mut self, source: u64, retained: u64) -> Result<bool, Error> {
        let timing_valid = self.frame_timing.active_span_valid();
        self.end_frame_timestamp()?;
        self.copy_present_source(source, retained)?;
        Ok(timing_valid)
    }

    pub(super) fn copy_present_source(&mut self, source: u64, retained: u64) -> Result<(), Error> {
        let image = self.graphics.images.get(&source).ok_or(Error::Missing)?;
        if image.aspect != vk::ImageAspectFlags::COLOR
            || image.layers != 1
            || image.extent.depth != 1
            || image.samples != vk::SampleCountFlags::TYPE_1
        {
            return Err(Error::Unsupported);
        }
        let (format, extent, kind) = (image.format, image.extent, image.kind);
        let view_kind = match kind {
            vk::ImageType::TYPE_1D => vk::ImageViewType::TYPE_1D,
            vk::ImageType::TYPE_2D => vk::ImageViewType::TYPE_2D,
            vk::ImageType::TYPE_3D => vk::ImageViewType::TYPE_3D,
            _ => return Err(Error::Unsupported),
        };
        let suspended = std::mem::replace(&mut self.frame_timing.suspended, true);
        let result = (|| {
            self.create_texture(
                retained,
                &TextureSpec {
                    format,
                    extent,
                    levels: 1,
                    layers: 1,
                    kind,
                    view_kind,
                    usage: vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST,
                    view_formats: &[format],
                },
            )?;
            let subresource = vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .layer_count(1);
            self.copy_texture_image(
                source,
                retained,
                vk::ImageCopy::default()
                    .src_subresource(subresource)
                    .dst_subresource(subresource)
                    .extent(extent),
            )
        })();
        self.frame_timing.suspended = suspended;
        result
    }
}
