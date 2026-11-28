//! Only private images participate: guest-source dependencies belong to the caller.
use super::resources::Image;
use ash::vk;

pub(super) fn begin<'a>(
    device: &ash::Device,
    command: vk::CommandBuffer,
    images: impl Iterator<Item = &'a Image>,
    first: bool,
) {
    let barriers: Vec<_> = images
        .map(|image| {
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(if first {
                    vk::PipelineStageFlags2::NONE
                } else {
                    vk::PipelineStageFlags2::COMPUTE_SHADER | vk::PipelineStageFlags2::COPY
                })
                .src_access_mask(if first {
                    vk::AccessFlags2::NONE
                } else {
                    vk::AccessFlags2::SHADER_WRITE | vk::AccessFlags2::TRANSFER_WRITE
                })
                .dst_stage_mask(
                    vk::PipelineStageFlags2::COMPUTE_SHADER | vk::PipelineStageFlags2::COPY,
                )
                .dst_access_mask(
                    vk::AccessFlags2::SHADER_READ
                        | vk::AccessFlags2::SHADER_WRITE
                        | vk::AccessFlags2::TRANSFER_WRITE,
                )
                .old_layout(if first {
                    vk::ImageLayout::UNDEFINED
                } else {
                    vk::ImageLayout::GENERAL
                })
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image.image)
                .subresource_range(image.range())
        })
        .collect();
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().image_memory_barriers(&barriers),
        );
    }
}

pub(super) fn compute(device: &ash::Device, command: vk::CommandBuffer, images: &[&Image]) {
    publish(
        device,
        command,
        images,
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::SHADER_WRITE,
    );
}

pub(super) fn publish(
    device: &ash::Device,
    command: vk::CommandBuffer,
    images: &[&Image],
    stage: vk::PipelineStageFlags2,
    access: vk::AccessFlags2,
) {
    let barriers: Vec<_> = images
        .iter()
        .map(|image| {
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(stage)
                .src_access_mask(access)
                .dst_stage_mask(
                    vk::PipelineStageFlags2::COMPUTE_SHADER | vk::PipelineStageFlags2::COPY,
                )
                .dst_access_mask(
                    vk::AccessFlags2::SHADER_READ
                        | vk::AccessFlags2::SHADER_WRITE
                        | vk::AccessFlags2::TRANSFER_READ,
                )
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image.image)
                .subresource_range(image.range())
        })
        .collect();
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().image_memory_barriers(&barriers),
        );
    }
}
