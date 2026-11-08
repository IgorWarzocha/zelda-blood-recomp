//! Compute dispatch into the stamp buffer.

use ash::vk;

pub(super) fn stamp(
    device: &ash::Device,
    command: vk::CommandBuffer,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    set: vk::DescriptorSet,
    groups: [u32; 3],
) {
    if groups.iter().any(|group| *group == 0) {
        return;
    }
    unsafe {
        device.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, pipeline);
        device.cmd_bind_descriptor_sets(
            command,
            vk::PipelineBindPoint::COMPUTE,
            layout,
            0,
            std::slice::from_ref(&set),
            &[],
        );
        device.cmd_dispatch(command, groups[0], groups[1], groups[2]);
    }
}
