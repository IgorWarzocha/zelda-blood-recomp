// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;
impl Av1Decoder {
    /// The size of the picture in `slot`, if one was decoded there.
    pub fn picture_size(&self, slot: u32) -> Option<(u32, u32)> {
        self.decoded
            .get(slot as usize)
            .copied()
            .flatten()
            .map(|extent| (extent.width, extent.height))
    }

    /// Enqueues a real NV12 transfer. The ticket leases the mapped storage
    /// through completion and every published picture reader.
    pub fn enqueue_readback(&mut self, slot: u32, pitch: u32) -> Result<ReadbackTicket, String> {
        let extent = self
            .decoded
            .get(slot as usize)
            .copied()
            .flatten()
            .ok_or_else(|| format!("no picture in DPB slot {slot}"))?;
        if pitch < extent.width.next_multiple_of(2) || pitch % 2 != 0 {
            return Err(format!(
                "NV12 pitch {pitch} is too small for width {}",
                extent.width
            ));
        }
        let size = nv12_size(extent.height, pitch);
        let index = self
            .readbacks
            .iter()
            .position(ReadbackWork::available)
            .ok_or("all video readback slots are leased")?;
        // Command-buffer and allocation reuse are separate from publication:
        // a completed mapping can still belong to guest slots or host readers.
        self.wait(self.readbacks[index].last)?;
        if self.readbacks[index]
            .buffer
            .as_ref()
            .is_none_or(|buffer| size as u64 > buffer.mapped.size)
        {
            self.readbacks[index].buffer = Some(ReadbackStorage::new(self.video.clone(), size)?);
        }
        let buffer = self.readbacks[index]
            .buffer
            .as_mut()
            .and_then(Arc::get_mut)
            .ok_or("video readback mapping still has readers")?
            .mapped
            .buffer;
        let (image, decoded) = self.outputs.get(slot as usize).map_or(
            (
                self.pictures[slot as usize].image,
                vk::ImageLayout::VIDEO_DECODE_DPB_KHR,
            ),
            |picture| (picture.image, vk::ImageLayout::VIDEO_DECODE_DST_KHR),
        );
        let layer = |aspect| {
            vk::ImageSubresourceLayers::default()
                .aspect_mask(aspect)
                .layer_count(1)
        };
        let regions = [
            vk::BufferImageCopy::default()
                .buffer_row_length(pitch)
                .image_subresource(layer(vk::ImageAspectFlags::PLANE_0))
                .image_extent(vk::Extent3D {
                    width: extent.width,
                    height: extent.height,
                    depth: 1,
                }),
            // The UV plane's texels are two bytes.
            vk::BufferImageCopy::default()
                .buffer_offset(pitch as u64 * extent.height as u64)
                .buffer_row_length(pitch / 2)
                .image_subresource(layer(vk::ImageAspectFlags::PLANE_1))
                .image_extent(vk::Extent3D {
                    width: extent.width.div_ceil(2),
                    height: extent.height.div_ceil(2),
                    depth: 1,
                }),
        ];
        let transition = |old, new| {
            vk::ImageMemoryBarrier2::default()
                .old_layout(old)
                .new_layout(new)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(color_layers(0, 1))
        };
        // submit() imports the preceding decode/transfer memory dependency;
        // this queue owns the layout transitions around the actual copy.
        let to_copy = [transition(decoded, vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .dst_stage_mask(vk::PipelineStageFlags2::COPY)
            .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)];
        let back = [transition(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, decoded)
            .src_stage_mask(vk::PipelineStageFlags2::COPY)];
        let host = [vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(buffer)
            .size(vk::WHOLE_SIZE)];
        let device = &self.video.device;
        let command = self.readbacks[index].command;
        // SAFETY: the command buffer is idle; the image and buffer are live.
        unsafe {
            device
                .reset_command_buffer(command, vk::CommandBufferResetFlags::empty())
                .map_err(vk_error("vkResetCommandBuffer (video readback)"))?;
            device
                .begin_command_buffer(
                    command,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(vk_error("vkBeginCommandBuffer (video)"))?;
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default().image_memory_barriers(&to_copy),
            );
            device.cmd_copy_image_to_buffer(
                command,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                buffer,
                &regions,
            );
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default()
                    .image_memory_barriers(&back)
                    .buffer_memory_barriers(&host),
            );
            device
                .end_command_buffer(command)
                .map_err(vk_error("vkEndCommandBuffer (video)"))?;
        }
        let value = self.submit(false, command)?;
        self.readbacks[index].last = value;
        self.readbacks[index].leased = true;
        Ok(ReadbackTicket { index, value, size })
    }
}
