//! The scene cut owns immutable HDR texels, not an alias of later guest work.
use super::*;
use vk::graphics as g;

impl Executor {
    pub(super) fn snapshot_scene_color(
        &mut self,
        source: u64,
        size: [u32; 2],
    ) -> Result<u64, Error> {
        let image = self.id()?;
        let extent = v::Extent3D {
            width: size[0],
            height: size[1],
            depth: 1,
        };
        self.gpu
            .create_texture(
                image,
                &g::TextureSpec {
                    format: v::Format::B10G11R11_UFLOAT_PACK32,
                    extent,
                    levels: 1,
                    layers: 1,
                    kind: v::ImageType::TYPE_2D,
                    view_kind: v::ImageViewType::TYPE_2D,
                    usage: v::ImageUsageFlags::TRANSFER_DST | v::ImageUsageFlags::SAMPLED,
                    view_formats: &[],
                },
            )
            .map_err(Error::Renderer)?;
        let subresource = v::ImageSubresourceLayers::default()
            .aspect_mask(v::ImageAspectFlags::COLOR)
            .layer_count(1);
        if let Err(error) = self.gpu.copy_texture_image(
            source,
            image,
            v::ImageCopy::default()
                .src_subresource(subresource)
                .dst_subresource(subresource)
                .extent(extent),
        ) {
            self.gpu.destroy_texture(image).map_err(Error::Renderer)?;
            return Err(Error::Renderer(error));
        }
        Ok(image)
    }
}
