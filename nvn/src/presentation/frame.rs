use super::driver::Flight;
use crate::{Error, Surface, context::Context};
use ash::vk;
use std::{sync::Arc, time::Instant};

/// GPU completion and presentation-engine ownership are different fences.
/// The latter gates reuse of the binary signal consumed by vkQueuePresentKHR.
pub(super) struct Frame {
    device: ash::Device,
    pool: vk::CommandPool,
    pub cmd: vk::CommandBuffer,
    pub acquired: vk::Semaphore,
    pub ready: vk::Semaphore,
    pub acquire_fence: vk::Fence,
    pub copy_fence: vk::Fence,
    pub present_fence: vk::Fence,
    pub acquired_image: bool,
    pub source: Option<Surface>,
    pub flight: Arc<Flight>,
}

impl Frame {
    pub fn new(ctx: &Context) -> Result<Self, Error> {
        let mut slot = Self {
            device: ctx.vk.clone(),
            pool: vk::CommandPool::null(),
            cmd: vk::CommandBuffer::null(),
            acquired: vk::Semaphore::null(),
            ready: vk::Semaphore::null(),
            acquire_fence: vk::Fence::null(),
            copy_fence: vk::Fence::null(),
            present_fence: vk::Fence::null(),
            acquired_image: false,
            source: None,
            flight: Arc::new(Flight::default()),
        };
        unsafe {
            slot.pool = slot.device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .flags(vk::CommandPoolCreateFlags::TRANSIENT)
                    .queue_family_index(ctx.family),
                None,
            )?;
            slot.cmd = slot.device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(slot.pool)
                    .command_buffer_count(1)
                    .level(vk::CommandBufferLevel::PRIMARY),
            )?[0];
            slot.acquired = slot
                .device
                .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
            slot.ready = slot
                .device
                .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
            slot.acquire_fence = slot
                .device
                .create_fence(&vk::FenceCreateInfo::default(), None)?;
            slot.copy_fence = slot
                .device
                .create_fence(&vk::FenceCreateInfo::default(), None)?;
            slot.present_fence = slot
                .device
                .create_fence(&vk::FenceCreateInfo::default(), None)?;
        }
        Ok(slot)
    }

    fn wait_gpu(&self, fenced: bool, timeout: u64) -> Result<bool, Error> {
        // Acquire's two signals are independent. The copy fence proves the
        // semaphore wait was consumed, not that the acquire fence can be reset.
        let mut fences = [vk::Fence::null(); 3];
        let mut n = 0;
        for (pending, fence) in [
            (self.acquired_image, self.acquire_fence),
            (self.source.is_some(), self.copy_fence),
            (fenced, self.present_fence),
        ] {
            if pending {
                fences[n] = fence;
                n += 1;
            }
        }
        if n == 0 {
            return Ok(true);
        }
        match unsafe { self.device.wait_for_fences(&fences[..n], true, timeout) } {
            Ok(()) => Ok(true),
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub fn reset(&mut self, timeout: u64) -> Result<bool, Error> {
        if !self.acquired_image {
            return Ok(true);
        }
        let start = Instant::now();
        // An unqueued present leaves the binary ready semaphore signaled
        // and the image acquired. Neither is a reusable frame-slot state.
        if self.flight.fence(timeout) != Some(true) {
            return Ok(false);
        }
        let remaining = timeout.saturating_sub(start.elapsed().as_nanos() as u64);
        if !self.wait_gpu(true, remaining)? {
            return Ok(false);
        }
        unsafe {
            self.device
                .reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty())?;
            self.device
                .reset_fences(&[self.acquire_fence, self.copy_fence, self.present_fence])?;
        }
        self.source = None;
        self.acquired_image = false;
        self.flight.reset();
        Ok(true)
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let fenced = self.flight.fence(u64::MAX) == Some(true);
        if let Err(error) = self.wait_gpu(fenced, u64::MAX) {
            eprintln!("nvn: presentation fence retirement: {error}");
        }
        unsafe {
            self.device.destroy_fence(self.acquire_fence, None);
            self.device.destroy_fence(self.copy_fence, None);
            self.device.destroy_fence(self.present_fence, None);
            self.device.destroy_semaphore(self.acquired, None);
            self.device.destroy_semaphore(self.ready, None);
            self.device.destroy_command_pool(self.pool, None);
        }
    }
}
