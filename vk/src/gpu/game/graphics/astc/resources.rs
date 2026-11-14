//! Decoder-owned scratch and explicit transfer visibility.
use crate::gpu::buffer::Buffer;
use ash::vk;

#[derive(Default)]
pub(super) struct Resources {
    pub(super) buffers: Vec<Buffer>,
    pub(super) pool: vk::DescriptorPool,
    pub(super) set: vk::DescriptorSet,
    pub(super) tables_ready: bool,
}

impl Resources {
    pub(super) fn destroy(self, device: &ash::Device) {
        unsafe { device.destroy_descriptor_pool(self.pool, None) };
        for buffer in self.buffers {
            buffer.destroy(device);
        }
    }
}

pub(super) fn barrier(
    device: &ash::Device,
    command: vk::CommandBuffer,
    src_stage: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst_stage: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
) {
    let memory = vk::MemoryBarrier2::default()
        .src_stage_mask(src_stage)
        .src_access_mask(src_access)
        .dst_stage_mask(dst_stage)
        .dst_access_mask(dst_access);
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().memory_barriers(&[memory]),
        )
    };
}
