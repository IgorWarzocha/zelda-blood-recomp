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

    /// Copies the picture in `slot` into `out` as NV12 with rows `pitch`
    /// bytes apart (`nv12_size(height, pitch)` bytes).
    pub fn read_nv12(&mut self, slot: u32, pitch: u32, out: &mut [u8]) -> Result<(), String> {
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
        if out.len() < size {
            return Err(format!("NV12 output holds {} of {size} bytes", out.len()));
        }
        if size as u64 > self.readback.size {
            let video = self.video.clone();
            self.readback.destroy(&video);
            self.readback = Mapped::new(
                &video,
                size as u64,
                vk::BufferUsageFlags::TRANSFER_DST,
                true,
            )?;
        }
        let image = self.pictures[slot as usize].image;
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
        let to_copy = [transition(
            vk::ImageLayout::VIDEO_DECODE_DPB_KHR,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        )
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)];
        let back = [transition(
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::ImageLayout::VIDEO_DECODE_DPB_KHR,
        )
        .src_stage_mask(vk::PipelineStageFlags2::COPY)];
        let host = [vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(self.readback.buffer)
            .size(vk::WHOLE_SIZE)];
        let device = &self.video.device;
        let command = self.transfer_command;
        // SAFETY: the command buffer is idle; the image and buffer are live.
        unsafe {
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
                self.readback.buffer,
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
        self.video.submit(
            &self.video.transfer_queue,
            command,
            self.fence,
            self.semaphore,
            self.submitted,
        )?;
        self.submitted = true;
        if !self.readback.coherent {
            let range = vk::MappedMemoryRange::default()
                .memory(self.readback.memory)
                .size(vk::WHOLE_SIZE);
            // SAFETY: the memory is mapped.
            unsafe { device.invalidate_mapped_memory_ranges(&[range]) }
                .map_err(vk_error("vkInvalidateMappedMemoryRanges (video)"))?;
        }
        // SAFETY: the copy finished; the mapping holds `size` bytes.
        let picture = unsafe { std::slice::from_raw_parts(self.readback.pointer, size) };
        out[..size].copy_from_slice(picture);
        Ok(())
    }
}
