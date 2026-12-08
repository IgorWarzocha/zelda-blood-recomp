//! Command-buffer event words are real queue operations. CPU publication still
//! waits for the exact writer and its shader-fault verdict through its receipt.
use crate::{Error, allocation::Span, context::Context};
use ash::vk;
use std::sync::Arc;

pub(crate) struct Engine {
    ctx: Arc<Context>,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
}

impl Engine {
    pub(crate) fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(16)];
        let layout = unsafe {
            ctx.vk.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&ranges),
                None,
            )
        }?;
        let mut engine = Self {
            ctx: ctx.clone(),
            layout,
            pipeline: vk::Pipeline::null(),
        };
        let spirv = include_bytes!("event/signal.comp.spv")
            .chunks_exact(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect::<Vec<_>>();
        let shader = native_vk::graphics::DeviceShaderStage {
            stage: vk::ShaderStageFlags::COMPUTE,
            spirv: &spirv,
            specialization: &[],
            subgroup32: false,
            full_subgroups: false,
        };
        engine.pipeline = unsafe {
            ctx.renderer
                .create_compute_pipeline(layout, &shader, "nvn.event")
        }?;
        Ok(engine)
    }

    pub(crate) fn record_signal(&self, cmd: vk::CommandBuffer, destination: &Span, add: bool, value: u32) {
        // A command signal publishes its preceding queue prefix.
        let release = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(
                vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE,
            )];
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&(destination.buffer.address + destination.offset).to_ne_bytes());
        bytes[8..12].copy_from_slice(&value.to_ne_bytes());
        bytes[12..].copy_from_slice(&u32::from(add).to_ne_bytes());
        let vk = &self.ctx.vk;
        unsafe {
            vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().memory_barriers(&release),
            );
            vk.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            vk.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &bytes,
            );
            vk.cmd_dispatch(cmd, 1, 1, 1);
            // Both SET and ADD write to guest-observable event words; ensure
            // COMPUTE_SHADER_WRITE -> HOST_READ visibility when host-mapped/imported.
            if destination.buffer.memory.is_host_imported() || destination.buffer.raw_host.is_some() {
                let host = [vk::BufferMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                    .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                    .dst_access_mask(vk::AccessFlags2::HOST_READ)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .buffer(destination.buffer.handle)
                    .offset(destination.offset)
                    .size(4)];
                vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&host),
                );
            }
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_pipeline(self.pipeline, None);
            self.ctx.vk.destroy_pipeline_layout(self.layout, None);
        }
    }
}
