use super::super::GameRenderer;
use crate::Error;
use ash::vk;

impl GameRenderer {
    pub(in super::super) fn begin_graphics(&mut self) -> Result<vk::CommandBuffer, Error> {
        self.recording_command()
    }

    pub(in super::super) fn finish_graphics(&mut self) -> Result<(), Error> {
        self.record_operation()
    }
}

pub(in super::super) fn image_barrier(
    device: &ash::Device,
    command: vk::CommandBuffer,
    image: vk::Image,
    aspect: vk::ImageAspectFlags,
    levels: u32,
    layers: u32,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
) {
    let barrier = vk::ImageMemoryBarrier2::default()
        .src_stage_mask(if old == vk::ImageLayout::UNDEFINED {
            vk::PipelineStageFlags2::NONE
        } else {
            vk::PipelineStageFlags2::ALL_COMMANDS
        })
        .src_access_mask(if old == vk::ImageLayout::UNDEFINED {
            vk::AccessFlags2::NONE
        } else {
            vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE
        })
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
        .old_layout(old)
        .new_layout(new)
        .image(image)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .subresource_range(
            vk::ImageSubresourceRange::default()
                .aspect_mask(aspect)
                .level_count(levels)
                .layer_count(layers),
        );
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
        )
    };
}

pub(in super::super) fn memory_barrier(device: &ash::Device, command: vk::CommandBuffer) {
    let barrier = vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS | vk::PipelineStageFlags2::HOST)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE | vk::AccessFlags2::HOST_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS | vk::PipelineStageFlags2::HOST)
        .dst_access_mask(
            vk::AccessFlags2::MEMORY_READ
                | vk::AccessFlags2::MEMORY_WRITE
                | vk::AccessFlags2::HOST_READ,
        );
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().memory_barriers(&[barrier]),
        )
    };
}
