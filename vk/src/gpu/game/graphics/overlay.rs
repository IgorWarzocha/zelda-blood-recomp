//! The player UI is composited over an already-rendered guest image.
//! Shader assets are built from the adjacent sources with glslc --target-env=vulkan1.4.
mod create;
use super::super::super::{buffer::Buffer, memory};
use super::{super::GameRenderer, PresentOverlay};
use crate::Error;
use ash::vk;

struct OverlayPipeline {
    handle: vk::Pipeline,
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
}

impl OverlayPipeline {
    fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_pipeline(self.handle, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

pub(super) struct Overlay {
    width: u32,
    height: u32,
    format: vk::Format,
    pipeline: Option<OverlayPipeline>,
    image: vk::Image,
    memory: Option<memory::GpuAllocation>,
    view: vk::ImageView,
    sampler: vk::Sampler,
    staging: Option<Buffer>,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    initialized: bool,
    pixels: Option<std::sync::Arc<Vec<u8>>>,
    upload_pending: bool,
}
impl Overlay {
    pub(super) fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_descriptor_pool(self.pool, None);
            device.destroy_sampler(self.sampler, None);
            device.destroy_image_view(self.view, None);
            device.destroy_image(self.image, None);
            drop(self.memory);
        }
        if let Some(staging) = self.staging {
            staging.destroy(device);
        }
        if let Some(pipeline) = self.pipeline {
            pipeline.destroy(device);
        }
    }
}
impl GameRenderer {
    pub(in super::super) fn prepare_overlay(
        &mut self,
        slot: usize,
        pixels: &PresentOverlay,
        format: vk::Format,
    ) -> Result<(), Error> {
        let size = u64::from(pixels.width)
            .checked_mul(u64::from(pixels.height))
            .and_then(|n| n.checked_mul(4))
            .ok_or(Error::Memory)?;
        let limits = self.adapter.limits;
        if size == 0
            || size != pixels.rgba.len() as u64
            || pixels.width > limits.max_image_dimension2_d
            || pixels.height > limits.max_image_dimension2_d
        {
            return Err(Error::Memory);
        }
        if self.graphics.overlays[slot]
            .as_ref()
            .is_some_and(|o| (o.width, o.height, o.format) != (pixels.width, pixels.height, format))
        {
            if let Some(overlay) = self.graphics.overlays[slot].take() {
                self.defer_release(move |device| overlay.destroy(device));
            }
        }
        if self.graphics.overlays[slot].is_none() {
            self.graphics.overlays[slot] =
                Some(Overlay::create(self, pixels.width, pixels.height, format)?);
        }
        let overlay = self.graphics.overlays[slot]
            .as_mut()
            .ok_or(Error::Missing)?;
        if overlay
            .pixels
            .as_ref()
            .is_some_and(|previous| std::sync::Arc::ptr_eq(previous, &pixels.rgba))
        {
            return Ok(());
        }
        overlay
            .staging
            .as_ref()
            .ok_or(Error::Memory)?
            .upload(0, &pixels.rgba)?;
        overlay.pixels = Some(pixels.rgba.clone());
        overlay.upload_pending = true;
        Ok(())
    }

    pub(in super::super) fn record_overlay(
        &mut self,
        slot: usize,
        command: vk::CommandBuffer,
        target: vk::ImageView,
        extent: vk::Extent2D,
    ) -> Result<(), Error> {
        let overlay = self.graphics.overlays[slot]
            .as_mut()
            .ok_or(Error::Missing)?;
        let pipeline = overlay.pipeline.as_ref().ok_or(Error::Pipeline)?;
        let device = &self.logical.device;
        if overlay.upload_pending {
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            let to_copy = vk::ImageMemoryBarrier2::default()
                .src_stage_mask(if overlay.initialized {
                    vk::PipelineStageFlags2::FRAGMENT_SHADER
                } else {
                    vk::PipelineStageFlags2::NONE
                })
                .src_access_mask(if overlay.initialized {
                    vk::AccessFlags2::SHADER_SAMPLED_READ
                } else {
                    vk::AccessFlags2::NONE
                })
                .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .old_layout(if overlay.initialized {
                    vk::ImageLayout::GENERAL
                } else {
                    vk::ImageLayout::UNDEFINED
                })
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(overlay.image)
                .subresource_range(range);
            let copy = vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width: overlay.width,
                    height: overlay.height,
                    depth: 1,
                });
            unsafe {
                device.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().image_memory_barriers(&[to_copy]),
                );
                // This private staging slot is physically retired before its host
                // upload. Queue submission publishes those flushed host writes.
                device.cmd_copy_buffer_to_image(
                    command,
                    overlay.staging.as_ref().ok_or(Error::Missing)?.buffer,
                    overlay.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[copy],
                );
                device.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().image_memory_barriers(&[
                        vk::ImageMemoryBarrier2::default()
                            .src_stage_mask(vk::PipelineStageFlags2::COPY)
                            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                            .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
                            .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
                            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                            .new_layout(vk::ImageLayout::GENERAL)
                            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .image(overlay.image)
                            .subresource_range(range),
                    ]),
                );
            };
            overlay.initialized = true;
            overlay.upload_pending = false;
        }
        let colors = [vk::RenderingAttachmentInfo::default()
            .image_view(target)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)];
        let area = vk::Rect2D::default().extent(extent);
        unsafe {
            device.cmd_begin_rendering(
                command,
                &vk::RenderingInfo::default()
                    .render_area(area)
                    .layer_count(1)
                    .color_attachments(&colors),
            );
            device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline.handle);
            device.cmd_bind_descriptor_sets(
                command,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.layout,
                0,
                &[overlay.set],
                &[],
            );
            device.cmd_set_viewport(
                command,
                0,
                &[vk::Viewport {
                    x: 0.,
                    y: 0.,
                    width: extent.width as f32,
                    height: extent.height as f32,
                    min_depth: 0.,
                    max_depth: 1.,
                }],
            );
            device.cmd_set_scissor(command, 0, &[area]);
            device.cmd_draw(command, 4, 1, 0, 0);
            device.cmd_end_rendering(command);
        }
        Ok(())
    }
}
