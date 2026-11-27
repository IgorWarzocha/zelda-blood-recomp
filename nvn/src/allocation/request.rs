//! Exact size and compatible types for NVN placement and headroom policy.
use crate::context::Context;
use ash::vk;

#[derive(Clone, Copy)]
pub(super) enum Resource {
    Buffer(vk::Buffer),
    Image(vk::Image),
}

#[derive(Clone, Copy)]
pub(crate) struct Request {
    pub(crate) requirements: vk::MemoryRequirements,
    pub(super) resource: Resource,
    pub(super) dedicated: bool,
}

impl Request {
    pub(crate) fn buffer(ctx: &Context, buffer: vk::Buffer) -> Self {
        Self {
            requirements: unsafe { ctx.vk.get_buffer_memory_requirements(buffer) },
            resource: Resource::Buffer(buffer),
            dedicated: false,
        }
    }

    pub(crate) fn image(ctx: &Context, image: vk::Image) -> Self {
        Self {
            requirements: unsafe { ctx.vk.get_image_memory_requirements(image) },
            resource: Resource::Image(image),
            dedicated: false,
        }
    }
}
