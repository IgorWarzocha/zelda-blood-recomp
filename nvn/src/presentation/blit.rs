use super::overlay::{Overlay, Paint};
use crate::{Error, Surface, context::Context};
use ash::vk;

pub(super) const LAYERS: vk::ImageSubresourceLayers = vk::ImageSubresourceLayers {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    mip_level: 0,
    base_array_layer: 0,
    layer_count: 1,
};
pub(super) const RANGE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

pub(super) struct Blit {
    region: vk::ImageBlit,
    letterbox: bool,
    extent: vk::Extent2D,
}

impl Blit {
    pub fn new(
        source: vk::Extent3D,
        dest: vk::Extent2D,
        crop: Option<[u32; 4]>,
    ) -> Result<Self, Error> {
        let [x, y, w, h] = crop.unwrap_or([0, 0, source.width, source.height]);
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|end| end > source.width)
            || y.checked_add(h).is_none_or(|end| end > source.height)
        {
            return Err(Error::Invalid("present crop outside source"));
        }
        let (w64, h64) = (u64::from(w), u64::from(h));
        let (window_w, window_h) = (u64::from(dest.width), u64::from(dest.height));
        let (fit_w, fit_h) = if window_w * h64 <= window_h * w64 {
            (dest.width, (window_w * h64 / w64).max(1) as u32)
        } else {
            ((window_h * w64 / h64).max(1) as u32, dest.height)
        };
        let left = (dest.width - fit_w) / 2;
        let top = (dest.height - fit_h) / 2;
        let point = |x, y, z| vk::Offset3D {
            x: x as i32,
            y: y as i32,
            z,
        };
        Ok(Self {
            region: vk::ImageBlit::default()
                .src_subresource(LAYERS)
                .dst_subresource(LAYERS)
                .src_offsets([point(x, y, 0), point(x + w, y + h, 1)])
                .dst_offsets([point(left, top, 0), point(left + fit_w, top + fit_h, 1)]),
            letterbox: dest.width != fit_w || dest.height != fit_h,
            extent: dest,
        })
    }

    pub fn record(
        &self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        source: &Surface,
        target: vk::Image,
        filter: vk::Filter,
        overlay: Option<(&Overlay, Paint, vk::ImageView)>,
    ) -> Result<(), Error> {
        use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as P};
        let image = source.0.handle;
        let start = [
            barrier(image, L::GENERAL, L::TRANSFER_SRC_OPTIMAL)
                .src_stage_mask(P::ALL_COMMANDS)
                .src_access_mask(A::MEMORY_WRITE)
                .dst_stage_mask(P::BLIT)
                .dst_access_mask(A::TRANSFER_READ),
            barrier(target, L::UNDEFINED, L::TRANSFER_DST_OPTIMAL)
                // The acquire wait's second scope is ALL_TRANSFER. Chain it
                // into the layout transition, not merely into the blit.
                .src_stage_mask(P::ALL_TRANSFER)
                .dst_stage_mask(if self.letterbox { P::CLEAR } else { P::BLIT })
                .dst_access_mask(A::TRANSFER_WRITE),
        ];
        let mut after_blit = [
            // Continued guest recording expects GENERAL. The later writer
            // also depends on this read finishing, not on compositor scanout.
            barrier(image, L::TRANSFER_SRC_OPTIMAL, L::GENERAL)
                .src_stage_mask(P::BLIT)
                .src_access_mask(A::TRANSFER_READ)
                .dst_stage_mask(P::ALL_COMMANDS)
                .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE),
            barrier(target, L::TRANSFER_DST_OPTIMAL, L::PRESENT_SRC_KHR)
                .src_stage_mask(P::ALL_TRANSFER)
                .src_access_mask(A::TRANSFER_WRITE),
        ];
        if overlay.is_some() {
            after_blit[1] = barrier(target, L::TRANSFER_DST_OPTIMAL, L::COLOR_ATTACHMENT_OPTIMAL)
                .src_stage_mask(P::ALL_TRANSFER)
                .src_access_mask(A::TRANSFER_WRITE)
                .dst_stage_mask(P::COLOR_ATTACHMENT_OUTPUT)
                .dst_access_mask(A::COLOR_ATTACHMENT_READ | A::COLOR_ATTACHMENT_WRITE);
        }
        let vk = &ctx.vk;
        unsafe {
            vk.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&start),
            );
            if self.letterbox {
                vk.cmd_clear_color_image(
                    cmd,
                    target,
                    L::TRANSFER_DST_OPTIMAL,
                    &vk::ClearColorValue {
                        float32: [0.0, 0.0, 0.0, 1.0],
                    },
                    &[RANGE],
                );
                let clear = [
                    barrier(target, L::TRANSFER_DST_OPTIMAL, L::TRANSFER_DST_OPTIMAL)
                        .src_stage_mask(P::CLEAR)
                        .src_access_mask(A::TRANSFER_WRITE)
                        .dst_stage_mask(P::BLIT)
                        .dst_access_mask(A::TRANSFER_WRITE),
                ];
                vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&clear),
                );
            }
            vk.cmd_blit_image(
                cmd,
                image,
                L::TRANSFER_SRC_OPTIMAL,
                target,
                L::TRANSFER_DST_OPTIMAL,
                &[self.region],
                filter,
            );
            vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&after_blit),
            );
            if let Some((renderer, paint, view)) = overlay {
                renderer.record(cmd, paint, view, self.extent);
                let release = [
                    barrier(target, L::COLOR_ATTACHMENT_OPTIMAL, L::PRESENT_SRC_KHR)
                        .src_stage_mask(P::COLOR_ATTACHMENT_OUTPUT)
                        .src_access_mask(A::COLOR_ATTACHMENT_WRITE),
                ];
                vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&release),
                );
            }
            vk.end_command_buffer(cmd)?;
        }
        Ok(())
    }
}

pub(super) fn barrier(
    image: vk::Image,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .image(image)
        .old_layout(old)
        .new_layout(new)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .subresource_range(RANGE)
}
