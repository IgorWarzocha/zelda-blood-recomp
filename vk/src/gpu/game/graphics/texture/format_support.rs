//! Block-compatible colour views on drivers that reject the BC usage query.
use super::*;

impl GameRenderer {
    pub(super) fn image_format_limits(
        &self,
        spec: &TextureSpec<'_>,
        flags: vk::ImageCreateFlags,
        usage: vk::ImageUsageFlags,
    ) -> Result<(vk::ImageFormatProperties, bool), vk::Result> {
        match self.query_image_format(spec, flags, usage) {
            Ok(limits) => Ok((limits, false)),
            Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED)
                if self.raw_bc_color_attachment(spec, flags, usage) =>
            {
                let sampled = usage & !vk::ImageUsageFlags::COLOR_ATTACHMENT;
                let limits = self.query_image_format(spec, flags, sampled)?;
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("vk: BC colour attachment format query rejected; using checked raw block view with extended usage"));
                Ok((limits, true))
            }
            Err(error) => Err(error),
        }
    }

    fn query_image_format(
        &self,
        spec: &TextureSpec<'_>,
        flags: vk::ImageCreateFlags,
        usage: vk::ImageUsageFlags,
    ) -> Result<vk::ImageFormatProperties, vk::Result> {
        unsafe {
            self.loaded
                .instance()
                .get_physical_device_image_format_properties(
                    self.adapter.physical,
                    spec.format,
                    spec.kind,
                    vk::ImageTiling::OPTIMAL,
                    usage,
                    flags,
                )
        }
    }

    fn raw_bc_color_attachment(
        &self,
        spec: &TextureSpec<'_>,
        flags: vk::ImageCreateFlags,
        usage: vk::ImageUsageFlags,
    ) -> bool {
        if spec.kind != vk::ImageType::TYPE_2D
            || !usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            || !flags.contains(
                vk::ImageCreateFlags::EXTENDED_USAGE
                    | vk::ImageCreateFlags::BLOCK_TEXEL_VIEW_COMPATIBLE,
            )
        {
            return false;
        }
        spec.view_formats.iter().any(|&format| {
            block_view_compatible(spec.format, format)
                && unsafe {
                    self.loaded
                        .instance()
                        .get_physical_device_format_properties(self.adapter.physical, format)
                        .optimal_tiling_features
                        .contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT)
                }
        })
    }
}
