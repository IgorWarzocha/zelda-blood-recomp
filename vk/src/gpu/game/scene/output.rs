//! FSR results remain ordinary native images/views for the real composite draw.
use super::{SceneOutput, SceneSettings};
use crate::{
    Error,
    gpu::game::{
        GameRenderer,
        graphics::{TextureSpec, TextureView},
    },
};
use ash::vk;

impl GameRenderer {
    pub(super) fn create_scene_output(
        &mut self,
        output: SceneOutput,
        settings: &SceneSettings,
    ) -> Result<fsr::View, Error> {
        let format = vk::Format::R16G16B16A16_SFLOAT;
        let usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED;
        let size = vk::Extent3D {
            width: settings.output_width,
            height: settings.output_height,
            depth: 1,
        };
        self.create_texture(
            output.image,
            &TextureSpec {
                format,
                extent: size,
                levels: 1,
                layers: 1,
                kind: vk::ImageType::TYPE_2D,
                view_kind: vk::ImageViewType::TYPE_2D,
                usage,
                view_formats: &[format],
            },
        )?;
        self.create_texture_view(
            output.view,
            output.image,
            &TextureView {
                format,
                kind: vk::ImageViewType::TYPE_2D,
                aspect: vk::ImageAspectFlags::COLOR,
                base_level: 0,
                levels: 1,
                base_layer: 0,
                layers: 1,
                components: vk::ComponentMapping {
                    a: vk::ComponentSwizzle::ONE,
                    ..Default::default()
                },
                usage: vk::ImageUsageFlags::SAMPLED,
            },
        )?;
        let image = self
            .graphics
            .images
            .get(&output.image)
            .ok_or(Error::Missing)?
            .handle;
        // B10G11R11 sampling exposes alpha=1. Preserve that consumer contract,
        // but use an identity-swizzled view for the actual storage-image writes.
        let storage = unsafe {
            self.logical.device.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(format)
                    .subresource_range(
                        vk::ImageSubresourceRange::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .level_count(1)
                            .layer_count(1),
                    ),
                None,
            )
        }
        .map_err(|_| Error::Memory)?;
        self.defer_release(move |device| unsafe {
            device.destroy_image_view(storage, None);
        });
        Ok(fsr::View {
            image,
            view: storage,
            width: size.width,
            height: size.height,
        })
    }
}
