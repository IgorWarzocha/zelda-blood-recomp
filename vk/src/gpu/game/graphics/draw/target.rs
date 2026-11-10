use super::*;

impl GameRenderer {
    pub(super) fn validate_target(
        &self,
        id: u64,
        area: vk::Rect2D,
        usage: vk::ImageUsageFlags,
        aspect: vk::ImageAspectFlags,
        clear: bool,
        validation: &mut preflight::Validation,
    ) -> Option<&View> {
        let Some(view) = self.graphics.views.get(&id) else {
            validation.require(
                false,
                Error::Missing,
                format_args!("target view={id:#x} missing"),
            );
            return None;
        };
        for (valid, reason) in [
            (view.levels == 1, "level_count"),
            (view.layers == 1, "layer_count"),
            (view.usage.contains(usage), "usage"),
            (view.aspect.contains(aspect), "aspect"),
        ] {
            validation.require(valid, Error::Unsupported, format_args!("target view={id:#x} {reason} required_usage={usage:?} required_aspect={aspect:?}"));
        }
        let Some(image) = self.graphics.images.get(&view.image) else {
            validation.require(
                false,
                Error::Missing,
                format_args!("target view={id:#x} image={:#x} missing", view.image),
            );
            return Some(view);
        };
        let width = (image.extent.width >> view.base_level).max(1);
        let height = (image.extent.height >> view.base_level).max(1);
        validation.require(
            image.kind != vk::ImageType::TYPE_3D || view.depth_slice,
            Error::Unsupported,
            format_args!("target view={id:#x} 3D image requires 2D Z-slice attachment view"),
        );
        for (valid, reason) in [
            (
                (area.offset.x as u32)
                    .checked_add(area.extent.width)
                    .is_some_and(|n| n <= width),
                "area_width",
            ),
            (
                (area.offset.y as u32)
                    .checked_add(area.extent.height)
                    .is_some_and(|n| n <= height),
                "area_height",
            ),
        ] {
            validation.require(
                valid,
                Error::Memory,
                format_args!("target view={id:#x} {reason} mip_extent={width}x{height}"),
            );
        }
        let layer = if view.depth_slice { 0 } else { view.base_layer };
        validation.require(
            clear
                || image.initialized[(layer * image.levels + view.base_level) as usize]
                    .contains(aspect),
            Error::Missing,
            format_args!("target view={id:#x} uninitialized required_aspect={aspect:?}"),
        );
        Some(view)
    }
}
