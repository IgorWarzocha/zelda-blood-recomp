//! Install one calibration before each accepted execution of timestamp work.
use super::{Engine, buffer_barrier};
use crate::{Error, allocation::Buffer, context::Context};
use ash::vk;
use std::{collections::VecDeque, ptr::NonNull, sync::Arc};
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

pub(super) const BYTES: u64 = 32;

pub(crate) struct Clock {
    pub engine: Arc<Engine>,
    now: fn() -> u64,
    hz: u64,
    scale: f64,
    pending: VecDeque<(u64, Slot)>,
    free: Vec<Slot>,
    failed: Option<Slot>,
}

impl Clock {
    pub fn new(ctx: &Arc<Context>, now: fn() -> u64, hz: u64) -> Result<Self, Error> {
        let support = ctx.timestamps.as_ref().ok_or(Error::Invalid(
            "requires device-calibrated Vulkan timestamps and Float64",
        ))?;
        Ok(Self {
            engine: Arc::new(Engine::new(ctx)?),
            now,
            hz,
            scale: support.period * hz as f64 / 1_000_000_000.0,
            pending: VecDeque::new(),
            free: Vec::new(),
            failed: None,
        })
    }

    pub fn prepare(&mut self) -> Result<Slot, Error> {
        let support = self
            .engine
            .ctx
            .timestamps
            .as_ref()
            .expect("qualified timestamp clock");
        let sample =
            unsafe { native_vk::timestamp_calibration::sample(&support.api, self.now, self.hz) }?;
        let mut slot = self
            .free
            .pop()
            .map_or_else(|| Slot::new(&self.engine), Ok)?;
        slot.install([sample.gpu, sample.guest, support.mask, self.scale.to_bits()]);
        Ok(slot)
    }

    pub fn accept(&mut self, value: u64, slot: Slot) {
        self.pending.push_back((value, slot));
    }

    pub fn cancel(&mut self, slot: Slot, lost: bool) {
        if lost {
            self.failed = Some(slot);
        } else {
            self.free.push(slot);
        }
    }

    pub fn retire(&mut self, value: u64) {
        while self.pending.front().is_some_and(|(v, _)| *v <= value) {
            self.free.push(self.pending.pop_front().unwrap().1);
        }
    }
}

pub(crate) struct Slot {
    staging: Arc<Buffer>,
    mapped: NonNull<u8>,
    pool: vk::CommandPool,
    pub command: vk::CommandBuffer,
}

// Each mapped slot is written exclusively by the device before submission.
// Only physical timeline retirement puts it back in the writable free list.
unsafe impl Send for Slot {}

impl Slot {
    fn new(engine: &Engine) -> Result<Self, Error> {
        let ctx = &engine.ctx;
        let d = &ctx.vk;
        let staging = Buffer::new(ctx, BYTES, true)?;
        let pool = unsafe {
            d.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let create = || -> Result<_, Error> {
            let command = unsafe {
                d.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
            }?[0];
            let epoch = engine.epoch.handle;
            let before = [buffer_barrier(epoch, 0, BYTES)
                .src_stage_mask(P::COMPUTE_SHADER | P::COPY)
                .src_access_mask(A::SHADER_STORAGE_READ | A::TRANSFER_WRITE)
                .dst_stage_mask(P::COPY)
                .dst_access_mask(A::TRANSFER_WRITE)];
            let after = [buffer_barrier(epoch, 0, BYTES)
                .src_stage_mask(P::COPY)
                .src_access_mask(A::TRANSFER_WRITE)
                .dst_stage_mask(P::COMPUTE_SHADER)
                .dst_access_mask(A::SHADER_STORAGE_READ)];
            unsafe {
                d.begin_command_buffer(command, &vk::CommandBufferBeginInfo::default())?;
                d.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&before),
                );
                d.cmd_copy_buffer(
                    command,
                    staging.handle,
                    epoch,
                    &[vk::BufferCopy::default().size(BYTES)],
                );
                d.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&after),
                );
                d.end_command_buffer(command)?;
            }
            let mapped =
                unsafe { d.map_memory(staging.memory.raw, 0, BYTES, vk::MemoryMapFlags::empty()) }?;
            Ok((
                command,
                NonNull::new(mapped.cast::<u8>()).expect("Vulkan map returned null"),
            ))
        };
        match create() {
            Ok((command, mapped)) => Ok(Self {
                staging,
                mapped,
                pool,
                command,
            }),
            Err(e) => {
                unsafe { d.destroy_command_pool(pool, None) };
                Err(e)
            }
        }
    }

    fn install(&mut self, words: [u64; 4]) {
        let bytes: [u8; BYTES as usize] =
            std::array::from_fn(|i| words[i / 8].to_ne_bytes()[i % 8]);
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.mapped.as_ptr(), bytes.len()) };
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        unsafe {
            let d = &self.staging.ctx.vk;
            d.destroy_command_pool(self.pool, None);
            d.unmap_memory(self.staging.memory.raw);
        }
    }
}
