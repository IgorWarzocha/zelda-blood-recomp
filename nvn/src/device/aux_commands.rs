//! Private commands never escape their original queue's completion owner.
use crate::{Error, context::Context};
use ash::vk;
use std::sync::Arc;

pub(super) struct Commands {
    ctx: Arc<Context>,
    pool: vk::CommandPool,
    idle: Vec<vk::CommandBuffer>,
}

impl Commands {
    pub(super) fn new(ctx: &Arc<Context>, family: u32) -> Result<Self, Error> {
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }?;
        Ok(Self {
            ctx: ctx.clone(),
            pool,
            idle: Vec::new(),
        })
    }

    pub(super) fn record(
        &mut self,
        write: impl FnOnce(vk::CommandBuffer) -> Result<(), Error>,
    ) -> Result<vk::CommandBuffer, Error> {
        let d = &self.ctx.vk;
        let cmd = if let Some(cmd) = self.idle.pop() {
            unsafe { d.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty()) }?;
            cmd
        } else {
            unsafe {
                d.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(self.pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
            }?[0]
        };
        let result = (|| {
            unsafe {
                d.begin_command_buffer(
                    cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )?;
            }
            write(cmd)?;
            unsafe { d.end_command_buffer(cmd) }?;
            Ok(cmd)
        })();
        if result.is_err() {
            self.recycle(cmd);
        }
        result
    }

    /// Call only for an unsubmitted recording or a completed physical command.
    pub(super) fn recycle(&mut self, cmd: vk::CommandBuffer) {
        self.idle.push(cmd);
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_command_pool(self.pool, None) };
    }
}
