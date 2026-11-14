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
                vk::Offset3D::default(),
                vk::Offset3D {
                    x: present.extent.width as i32,
                    y: present.extent.height as i32,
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
