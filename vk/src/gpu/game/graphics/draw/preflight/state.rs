use super::*;

impl GameRenderer {
    pub(super) fn validate_draw_state(
        &self,
        packet: &DrawPacket<'_>,
        limits: &vk::PhysicalDeviceLimits,
        validation: &mut Validation,
    ) {
        let v = packet.viewport;
        for (value, name) in [
            (v.x, "x"),
            (v.y, "y"),
            (v.width, "width"),
            (v.height, "height"),
            (v.min_depth, "min_depth"),
            (v.max_depth, "max_depth"),
        ] {
            validation.require(
                value.is_finite(),
                Error::Unsupported,
                format_args!("viewport {name} non_finite value={value:?}"),
            );
        }
        for (valid, reason) in [
            (v.width > 0.0, "width_nonpositive"),
            (v.height != 0.0, "height_zero"),
            (
                v.width <= limits.max_viewport_dimensions[0] as f32,
                "width_limit",
            ),
            (
                v.height.abs() <= limits.max_viewport_dimensions[1] as f32,
                "height_limit",
            ),
            (v.x >= limits.viewport_bounds_range[0], "x_min_bound"),
            (
                v.x + v.width <= limits.viewport_bounds_range[1],
                "x_max_bound",
            ),
            (
                v.y.min(v.y + v.height) >= limits.viewport_bounds_range[0],
                "y_min_bound",
            ),
            (
                v.y.max(v.y + v.height) <= limits.viewport_bounds_range[1],
                "y_max_bound",
            ),
            ((0.0..=1.0).contains(&v.min_depth), "min_depth_range"),
            ((0.0..=1.0).contains(&v.max_depth), "max_depth_range"),
            (
                packet.area.extent.width <= limits.max_framebuffer_width,
                "framebuffer_width_limit",
            ),
            (
                packet.area.extent.height <= limits.max_framebuffer_height,
                "framebuffer_height_limit",
            ),
            (packet.scissor.offset.x >= 0, "scissor_negative_x"),
            (packet.scissor.offset.y >= 0, "scissor_negative_y"),
            (
                (packet.scissor.offset.x as u32)
                    .checked_add(packet.scissor.extent.width)
                    .is_some_and(|n| n <= i32::MAX as u32),
                "scissor_x_end",
            ),
            (
                (packet.scissor.offset.y as u32)
                    .checked_add(packet.scissor.extent.height)
                    .is_some_and(|n| n <= i32::MAX as u32),
                "scissor_y_end",
            ),
        ] {
            validation.require(valid, Error::Unsupported, format_args!("raster {reason}"));
        }
    }
}
