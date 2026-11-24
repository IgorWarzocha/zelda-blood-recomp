//! Completion-owned command/bitstream/readback rings, independent of guest slots.
use super::*;

pub(crate) const IN_FLIGHT: usize = 3;
/// One video-timeline wait. The worker blocks here before `Drop`. A `TIMEOUT`
/// is recorded and `Drop` reuses it instead of waiting again, so one stuck
/// timeline costs this bound once (echora e1b9f7b9a961).
pub(super) const TIMELINE_WAIT_NS: u64 = 5_000_000_000;
// Guest slots retain released pictures; worker output and GPU admission each
// retain three more, plus the current publication. Clones exert real pressure.
const READBACKS: usize = crate::codec::SLOTS + 2 * IN_FLIGHT + 2;

pub(super) struct DecodeWork {
    pub command: vk::CommandBuffer,
    pub bitstream: Mapped,
    pub last: u64,
}

pub(super) struct ReadbackWork {
    pub command: vk::CommandBuffer,
    pub buffer: Option<Arc<ReadbackStorage>>,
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
        self.wait_for(value, TIMELINE_WAIT_NS)
            .map_err(vk_error("vkWaitSemaphores (video consumer)"))
    }

    /// `timeout` is nanoseconds, as `vkWaitSemaphores`. `TIMEOUT` means the
    /// submission may still be using the session.
    pub(super) fn wait_for(&self, value: u64, timeout: u64) -> Result<(), vk::Result> {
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
        match unsafe { self.video.device.wait_semaphores(&info, timeout) } {
            Ok(()) => {
                self.completed.set(value);
                Ok(())
            }
            Err(vk::Result::TIMEOUT) => {
                self.timed_out.set(true);
                Err(vk::Result::TIMEOUT)
            }
            Err(error) => Err(error),
        }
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
                .command_buffer_count(if decode { IN_FLIGHT } else { READBACKS } as u32);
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
                        buffer: None,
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
        let dependency = if self.outputs.is_empty() {
            "coincident-DPB-layout-order"
        } else {
            "distinct-output-layout-order"
        };
        eprintln!(
            "codec.av1 video_admission=timeline decode_ring={IN_FLIGHT} readback_ring={READBACKS} host_wait=byte-consumer-or-resource-reuse GPU_dependency={dependency} picture_storage=completed-mapped-lease"
        );
        Ok(())
    }

    pub fn readback_available(&self) -> bool {
        self.readbacks.iter().any(ReadbackWork::available)
    }

    pub fn finish_readback(
        &mut self,
        ticket: ReadbackTicket,
    ) -> Result<crate::codec::Pixels, String> {
        let work = self
            .readbacks
            .get(ticket.index)
            .ok_or("invalid video readback ticket")?;
        if !work.leased || work.last != ticket.value {
            return Err("stale video readback ticket".into());
        }
        self.wait(ticket.value)?;
        let storage = work
            .buffer
            .as_ref()
            .ok_or("missing video readback mapping")?;
        if ticket.size as u64 > storage.mapped.size {
            return Err("video readback exceeds mapped allocation".into());
        }
        if !storage.mapped.coherent {
            let range = vk::MappedMemoryRange::default()
                .memory(storage.mapped.memory)
                .size(vk::WHOLE_SIZE);
            // SAFETY: the mapped allocation is complete and remains leased.
            unsafe { self.video.device.invalidate_mapped_memory_ranges(&[range]) }
                .map_err(vk_error("vkInvalidateMappedMemoryRanges (video)"))?;
        }
        let bytes =
            crate::codec::Pixels::mapped(PublishedReadback::new(storage.clone(), ticket.size));
        self.readbacks[ticket.index].leased = false;
        Ok(bytes)
    }
}

impl ReadbackWork {
    pub(super) fn available(&self) -> bool {
        !self.leased
            && self
                .buffer
                .as_ref()
                .is_none_or(|buffer| Arc::strong_count(buffer) == 1)
    }
}
