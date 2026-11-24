// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;
impl Av1Decoder {
    fn picture_resource(
        &self,
        slot: u32,
        extent: vk::Extent2D,
    ) -> vk::VideoPictureResourceInfoKHR<'static> {
        vk::VideoPictureResourceInfoKHR::default()
            .coded_extent(extent)
            .image_view_binding(self.pictures[slot as usize].view)
    }

    /// Admits a decode; dependencies and surface lifetime follow the timeline.
    pub fn decode(&mut self, frame: &Av1Frame) -> Result<(), String> {
        if self.parameters == vk::VideoSessionParametersKHR::null() {
            return Err("AV1 frame before a sequence header".into());
        }
        if frame.slot >= SLOTS
            || frame.width > self.extent.width
            || frame.height > self.extent.height
        {
            return Err(format!(
                "AV1 frame {}x{} in slot {} does not fit the session ({}x{})",
                frame.width, frame.height, frame.slot, self.extent.width, self.extent.height
            ));
        }
        if frame.tile_offsets.len() != frame.tile_sizes.len() {
            return Err("AV1 frame tile offsets and sizes differ in number".into());
        }
        let extent = vk::Extent2D {
            width: frame.width,
            height: frame.height,
        };
        let mut references = Vec::with_capacity(frame.references.len());
        for (slot, info) in frame.references {
            let decoded = self
                .decoded
                .get(*slot as usize)
                .copied()
                .flatten()
                .ok_or_else(|| format!("AV1 frame references empty DPB slot {slot}"))?;
            if *slot == frame.slot {
                return Err(format!(
                    "AV1 frame decodes into slot {slot}, which it references"
                ));
            }
            references.push((*slot, *info, decoded));
        }

        let work = self.decode_next;
        self.wait(self.decode_work[work].last)?;
        // The bitstream, padded to the size alignment.
        let range = (frame.bitstream.len() as u64)
            .max(1)
            .next_multiple_of(self.size_alignment);
        if range > self.decode_work[work].bitstream.size {
            let video = self.video.clone();
            self.decode_work[work].bitstream.destroy(&video);
            self.decode_work[work].bitstream = Mapped::new(
                &video,
                range.next_power_of_two().max(1 << 20),
                vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR,
                false,
            )?;
        }
        // SAFETY: the mapping holds at least `range` bytes and no GPU work
        // reads it now.
        unsafe {
            let pointer = self.decode_work[work].bitstream.pointer;
            std::ptr::copy_nonoverlapping(frame.bitstream.as_ptr(), pointer, frame.bitstream.len());
            std::ptr::write_bytes(
                pointer.add(frame.bitstream.len()),
                0,
                range as usize - frame.bitstream.len(),
            );
        }
        if !self.decode_work[work].bitstream.coherent {
            let flush = vk::MappedMemoryRange::default()
                .memory(self.decode_work[work].bitstream.memory)
                .size(vk::WHOLE_SIZE);
            // SAFETY: the memory is mapped.
            unsafe { self.video.device.flush_mapped_memory_ranges(&[flush]) }
                .map_err(vk_error("vkFlushMappedMemoryRanges (video)"))?;
        }

        let resources: Vec<_> = references
            .iter()
            .map(|(slot, _, decoded)| self.picture_resource(*slot, *decoded))
            .collect();
        let target = self.picture_resource(frame.slot, extent);
        let destination = vk::VideoPictureResourceInfoKHR::default()
            .coded_extent(extent)
            .image_view_binding(if self.outputs.is_empty() {
                target.image_view_binding
            } else {
                self.outputs[frame.slot as usize].view
            });
        let mut slot_infos: Vec<_> = references
            .iter()
            .map(|(_, info, _)| {
                vk::VideoDecodeAV1DpbSlotInfoKHR::default().std_reference_info(info)
            })
            .collect();
        let mut setup_info =
            vk::VideoDecodeAV1DpbSlotInfoKHR::default().std_reference_info(&frame.slot_info);
        let slots: Vec<_> = references
            .iter()
            .zip(&resources)
            .zip(slot_infos.iter_mut())
            .map(|(((slot, _, _), resource), info)| {
                vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(*slot as i32)
                    .picture_resource(resource)
                    .push_next(info)
            })
            .collect();
        let setup = vk::VideoReferenceSlotInfoKHR::default()
            .slot_index(frame.slot as i32)
            .picture_resource(&target)
            .push_next(&mut setup_info);
        // Coding begins with the references bound and the target to be
        // activated (slot -1).
        let mut bound: Vec<_> = references
            .iter()
            .zip(&resources)
            .map(|((slot, _, _), resource)| {
                vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(*slot as i32)
                    .picture_resource(resource)
            })
            .collect();
        bound.push(
            vk::VideoReferenceSlotInfoKHR::default()
                .slot_index(-1)
                .picture_resource(&target),
        );
        let mut picture = vk::VideoDecodeAV1PictureInfoKHR::default()
            .std_picture_info(frame.picture)
            .reference_name_slot_indices(frame.reference_name_slot_indices)
            .frame_header_offset(frame.frame_header_offset)
            .tile_offsets(frame.tile_offsets)
            .tile_sizes(frame.tile_sizes);
        let decode = vk::VideoDecodeInfoKHR::default()
            .src_buffer(self.decode_work[work].bitstream.buffer)
            // Each ring entry owns a whole buffer; zero satisfies every
            // minBitstreamBufferOffsetAlignment without suballocation padding.
            .src_buffer_offset(0)
            .src_buffer_range(range)
            .dst_picture_resource(destination)
            .setup_reference_slot(&setup)
            .reference_slots(&slots)
            .push_next(&mut picture);
        let begin = vk::VideoBeginCodingInfoKHR::default()
            .video_session(self.session)
            .video_session_parameters(self.parameters)
            .reference_slots(&bound);

        let device = &self.video.device;
        let functions = self.video.video.fp();
        let command = self.decode_work[work].command;
        // SAFETY: this ring slot has retired; its bitstream and command buffer
        // stay owned until the new submission completes. StdVideo pointers
        // are consumed by recording, not retained by queue submission.
        unsafe {
            device
                .begin_command_buffer(
                    command,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(vk_error("vkBeginCommandBuffer (video)"))?;
            if self.fresh {
                let mut barrier: Vec<_> = self
                    .pictures
                    .iter()
                    .map(|picture| {
                        vk::ImageMemoryBarrier2::default()
                            .dst_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
                            .dst_access_mask(
                                vk::AccessFlags2::VIDEO_DECODE_READ_KHR
                                    | vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR,
                            )
                            .old_layout(vk::ImageLayout::UNDEFINED)
                            .new_layout(vk::ImageLayout::VIDEO_DECODE_DPB_KHR)
                            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .image(picture.image)
                            .subresource_range(color_layers(0, 1))
                    })
                    .collect();
                barrier.extend(self.outputs.iter().map(|picture| {
                    vk::ImageMemoryBarrier2::default()
                        .dst_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
                        .dst_access_mask(vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR)
                        .old_layout(vk::ImageLayout::UNDEFINED)
                        .new_layout(vk::ImageLayout::VIDEO_DECODE_DST_KHR)
                        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .image(picture.image)
                        .subresource_range(color_layers(0, 1))
                }));
                device.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().image_memory_barriers(&barrier),
                );
            }
            (functions.cmd_begin_video_coding_khr)(command, &begin);
            if self.fresh {
                let control = vk::VideoCodingControlInfoKHR::default()
                    .flags(vk::VideoCodingControlFlagsKHR::RESET);
                (functions.cmd_control_video_coding_khr)(command, &control);
            }
            (self.video.decode.fp().cmd_decode_video_khr)(command, &decode);
            (functions.cmd_end_video_coding_khr)(command, &vk::VideoEndCodingInfoKHR::default());
            device
                .end_command_buffer(command)
                .map_err(vk_error("vkEndCommandBuffer (video)"))?;
        }
        let value = self.submit(true, command)?;
        self.decode_work[work].last = value;
        self.decode_next = (work + 1) % IN_FLIGHT;
        self.fresh = false;
        self.decoded[frame.slot as usize] = Some(extent);
        Ok(())
    }
}
