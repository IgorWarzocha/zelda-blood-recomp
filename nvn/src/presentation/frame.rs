use crate::{Error, Surface, context::Context};
use ash::vk;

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
    pub present_pending: bool,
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
            present_pending: false,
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

    pub fn ready(&self) -> Result<bool, Error> {
        debug_assert!(!self.acquired_image || self.source.is_some());
        if self.present_pending && !unsafe { self.device.get_fence_status(self.present_fence) }? {
            return Ok(false);
        }
        if self.source.is_some() && !unsafe { self.device.get_fence_status(self.copy_fence) }? {
            return Ok(false);
        }
        // Acquire's two signals are independent. The copy fence proves the
        // semaphore wait was consumed, not that the acquire fence can be reset.
        if self.acquired_image && !unsafe { self.device.get_fence_status(self.acquire_fence) }? {
            return Ok(false);
        }
        Ok(true)
    }

    fn wait(&self) -> Result<(), Error> {
        let mut fences = [vk::Fence::null(); 3];
        let mut n = 0;
        for (pending, fence) in [
            (self.acquired_image, self.acquire_fence),
            (self.source.is_some(), self.copy_fence),
            (self.present_pending, self.present_fence),
        ] {
            if pending {
                fences[n] = fence;
                n += 1;
            }
        }
        if n != 0 {
            unsafe { self.device.wait_for_fences(&fences[..n], true, u64::MAX) }?;
        }
        Ok(())
    }

    pub fn reset(&mut self) -> Result<(), Error> {
        if !self.acquired_image {
            return Ok(());
        }
        self.wait()?;
        unsafe {
            self.device
                .reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty())?;
            self.device
                .reset_fences(&[self.acquire_fence, self.copy_fence, self.present_fence])?;
        }
        self.source = None;
        self.acquired_image = false;
        self.present_pending = false;
        Ok(())
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        if let Err(error) = self.wait() {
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
