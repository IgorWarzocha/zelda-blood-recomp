use super::*;

impl GameRenderer {
    pub(super) fn blit_guest(
        &mut self,
        id: u64,
        crop: vk::Rect2D,
        index: u32,
        slot: usize,
        overlay: bool,
    ) -> Result<(), Error> {
        let command = self.begin_graphics()?;
        let source = self.graphics.images.get(&id).ok_or(Error::Missing)?.handle;
        self.note_image_uses(command, [source]);
        let image = self.graphics.images.get(&id).ok_or(Error::Missing)?;
        let present = self.graphics.present.as_ref().ok_or(Error::Surface)?;
        let target = *present.images.get(index as usize).ok_or(Error::Surface)?;
        let extent = present.extent;
        let view = present.views.get(index as usize).copied();
        let device = &self.logical.device;
        image_barrier(
            device,
            command,
            image.handle,
            image.aspect,
            image.levels,
            image.layers,
            vk::ImageLayout::GENERAL,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        );
        image_barrier(
            device,
            command,
            target,
            vk::ImageAspectFlags::COLOR,
            1,
            1,
            if present.initialized[index as usize] {
                vk::ImageLayout::PRESENT_SRC_KHR
            } else {
                vk::ImageLayout::UNDEFINED
            },
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        );
        let layers = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        let (width, height) = if u64::from(extent.width) * u64::from(crop.extent.height)
            <= u64::from(extent.height) * u64::from(crop.extent.width)
        {
            (
                extent.width,
                (u64::from(extent.width) * u64::from(crop.extent.height)
                    / u64::from(crop.extent.width))
                .max(1) as u32,
            )
        } else {
            (
                (u64::from(extent.height) * u64::from(crop.extent.width)
                    / u64::from(crop.extent.height))
                .max(1) as u32,
                extent.height,
            )
        };
        let x = ((extent.width - width) / 2) as i32;
        let y = ((extent.height - height) / 2) as i32;
        if width != extent.width || height != extent.height {
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            unsafe {
                device.cmd_clear_color_image(
                    command,
                    target,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &vk::ClearColorValue {
                        float32: [0.0, 0.0, 0.0, 1.0],
                    },
                    &[range],
                );
                // The blit overwrites the centre of the cleared image.
                device.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().image_memory_barriers(&[
                        vk::ImageMemoryBarrier2::default()
                            .src_stage_mask(vk::PipelineStageFlags2::CLEAR)
                            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                            .dst_stage_mask(vk::PipelineStageFlags2::BLIT)
                            .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .image(target)
                            .subresource_range(range),
                    ]),
                );
            }
        }
        let region = vk::ImageBlit::default()
            .src_subresource(layers)
            .dst_subresource(layers)
            .src_offsets([
                vk::Offset3D {
                    x: crop.offset.x,
                    y: crop.offset.y,
                    z: 0,
                },
                vk::Offset3D {
                    x: crop.offset.x + crop.extent.width as i32,
                    y: crop.offset.y + crop.extent.height as i32,
                    z: 1,
                },
            ])
            .dst_offsets([
                vk::Offset3D { x, y, z: 0 },
                vk::Offset3D {
                    x: x + width as i32,
                    y: y + height as i32,
                    z: 1,
                },
            ]);
        unsafe {
            device.cmd_blit_image(
                command,
                image.handle,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                target,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
                vk::Filter::LINEAR,
            )
        };
        image_barrier(
            device,
            command,
            image.handle,
            image.aspect,
            image.levels,
            image.layers,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::ImageLayout::GENERAL,
        );
        if overlay {
            image_barrier(
                device,
                command,
                target,
                vk::ImageAspectFlags::COLOR,
                1,
                1,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            );
            self.record_overlay(slot, command, view.ok_or(Error::Surface)?, extent)?;
        }
        image_barrier(
            &self.logical.device,
            command,
            target,
            vk::ImageAspectFlags::COLOR,
            1,
            1,
            if overlay {
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL
            } else {
                vk::ImageLayout::TRANSFER_DST_OPTIMAL
            },
            vk::ImageLayout::PRESENT_SRC_KHR,
        );
        self.finish_graphics()?;
        self.graphics
            .present
            .as_mut()
            .ok_or(Error::Surface)?
            .initialized[index as usize] = true;
        Ok(())
    }
}
