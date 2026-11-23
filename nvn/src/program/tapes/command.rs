//! A whole tape owns execution and optional preprocessing primaries in one native pool.
use crate::{Error, context::Context};
use ash::vk;

pub(super) struct Command {
    device: native_vk::graphics::RetainedDevice,
    pool: vk::CommandPool,
    pub buffer: vk::CommandBuffer,
    pub preprocess: Option<vk::CommandBuffer>,
}

impl Command {
    pub fn new(ctx: &Context, preprocess: bool) -> Result<Self, Error> {
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let mut out = Self {
            device: ctx.renderer.clone(),
            pool,
            buffer: vk::CommandBuffer::null(),
            preprocess: None,
        };
        let buffers = unsafe {
            ctx.vk.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1 + u32::from(preprocess)),
            )
        }?;
        out.buffer = buffers[0];
        out.preprocess = buffers.get(1).copied();
        Ok(out)
    }
}

impl Drop for Command {
    fn drop(&mut self) {
        unsafe { self.device.device().destroy_command_pool(self.pool, None) };
    }
}
