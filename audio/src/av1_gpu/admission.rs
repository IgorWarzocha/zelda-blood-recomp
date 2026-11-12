//! Completion-owned command/bitstream/readback rings, independent of guest slots.
use super::*;

pub(crate) const IN_FLIGHT: usize = 3;

pub(super) struct DecodeWork {
    pub command: vk::CommandBuffer,
    pub bitstream: Mapped,
    pub last: u64,
}

pub(super) struct ReadbackWork {
    pub command: vk::CommandBuffer,
    pub buffer: Mapped,
    pub last: u64,
    pub leased: bool,
}

pub(crate) struct ReadbackTicket {
    pub(super) index: usize,
    pub(super) value: u64,
    pub(super) size: usize,
}

impl Av1Decoder {
    pub(super) fn wait(&self, value: u64) -> Result<(), String> {
        if value <= self.completed.get() {
            return Ok(());
        }
        let semaphores = [self.semaphore];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        // SAFETY: the session owns this timeline and every waited value was
        // submitted. A device-loss result also ends the lifetime of GPU work.
        unsafe { self.video.device.wait_semaphores(&info, u64::MAX) }
            .map_err(vk_error("vkWaitSemaphores (video consumer)"))?;
        self.completed.set(value);
        Ok(())
    }

    pub(super) fn submit(
        &mut self,
        decode: bool,
        command: vk::CommandBuffer,
    ) -> Result<u64, String> {
        let next = self
            .submitted
            .checked_add(1)
            .ok_or("video timeline exhausted")?;
        let queue = if decode {
            &self.video.decode_queue
        } else {
            &self.video.transfer_queue
        };
        self.video
            .submit(queue, command, self.semaphore, self.submitted, next)?;
        self.submitted = next;
        Ok(next)
    }

    pub(super) fn create_work(&mut self) -> Result<(), String> {
        let video = &self.video;
        for (family, pool, decode) in [
            (video.decode_family, &mut self.decode_pool, true),
            (video.transfer_family, &mut self.transfer_pool, false),
        ] {
            let info = vk::CommandPoolCreateInfo::default()
                .queue_family_index(family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
            // SAFETY: the session owns each pool, including partial creation.
            *pool = unsafe { video.device.create_command_pool(&info, None) }
                .map_err(vk_error("vkCreateCommandPool (video)"))?;
            let info = vk::CommandBufferAllocateInfo::default()
                .command_pool(*pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(IN_FLIGHT as u32);
            // SAFETY: the live pool owns the returned command buffers.
            let commands = unsafe { video.device.allocate_command_buffers(&info) }
                .map_err(vk_error("vkAllocateCommandBuffers (video)"))?;
            for command in commands {
                if decode {
                    self.decode_work.push(DecodeWork {
                        command,
                        bitstream: Mapped::NONE,
                        last: 0,
                    });
                } else {
                    self.readbacks.push(ReadbackWork {
                        command,
                        buffer: Mapped::NONE,
                        last: 0,
                        leased: false,
                    });
                }
            }
        }
        let mut timeline =
            vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut timeline);
        // SAFETY: the session owns this timeline through actual completion.
        self.semaphore = unsafe { video.device.create_semaphore(&info, None) }
            .map_err(vk_error("vkCreateSemaphore (video timeline)"))?;
        eprintln!(
            "codec.av1 video_admission=timeline decode_ring={IN_FLIGHT} readback_ring={IN_FLIGHT} host_wait=byte-consumer-or-resource-reuse GPU_dependency=coincident-DPB-layout-order"
        );
        Ok(())
    }

    pub fn readback_available(&self) -> bool {
        self.readbacks.iter().any(|work| !work.leased)
    }

    pub fn finish_readback(&mut self, ticket: ReadbackTicket) -> Result<Vec<u8>, String> {
        let work = self
            .readbacks
            .get(ticket.index)
            .ok_or("invalid video readback ticket")?;
        if !work.leased || work.last != ticket.value {
            return Err("stale video readback ticket".into());
        }
        self.wait(ticket.value)?;
        if !work.buffer.coherent {
            let range = vk::MappedMemoryRange::default()
                .memory(work.buffer.memory)
                .size(vk::WHOLE_SIZE);
            // SAFETY: the mapped allocation is complete and remains leased.
            unsafe { self.video.device.invalidate_mapped_memory_ranges(&[range]) }
                .map_err(vk_error("vkInvalidateMappedMemoryRanges (video)"))?;
        }
        // SAFETY: this ticket owns completed bytes until they have been copied.
        let bytes =
            unsafe { std::slice::from_raw_parts(work.buffer.pointer, ticket.size) }.to_vec();
        self.readbacks[ticket.index].leased = false;
        Ok(bytes)
    }
}
