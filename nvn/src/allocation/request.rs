//! Query actual binding requirements before deciding whether storage can be shared.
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
        let mut dedicated = vk::MemoryDedicatedRequirements::default();
        let mut out = vk::MemoryRequirements2::default().push_next(&mut dedicated);
        unsafe {
            ctx.vk.get_buffer_memory_requirements2(
                &vk::BufferMemoryRequirementsInfo2::default().buffer(buffer),
                &mut out,
            )
        };
        let requirements = out.memory_requirements;
        Self {
            requirements,
            resource: Resource::Buffer(buffer),
            dedicated: dedicated.requires_dedicated_allocation != 0
                || dedicated.prefers_dedicated_allocation != 0,
        }
    }

    pub(crate) fn image(ctx: &Context, image: vk::Image) -> Self {
        let mut dedicated = vk::MemoryDedicatedRequirements::default();
        let mut out = vk::MemoryRequirements2::default().push_next(&mut dedicated);
        unsafe {
            ctx.vk.get_image_memory_requirements2(
                &vk::ImageMemoryRequirementsInfo2::default().image(image),
                &mut out,
            )
        };
        let requirements = out.memory_requirements;
        Self {
            requirements,
            resource: Resource::Image(image),
            dedicated: dedicated.requires_dedicated_allocation != 0
                || dedicated.prefers_dedicated_allocation != 0,
        }
    }

    pub(super) fn buffer_address(self) -> bool {
        matches!(self.resource, Resource::Buffer(_))
    }
}
