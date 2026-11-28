//! Shared scene kernels used by the NVN renderer's sole reconstruction owner.
mod camera;
mod motion;
pub mod shared;

use crate::Error;
use ash::vk;
use std::path::PathBuf;

#[derive(Clone)]
pub struct SceneSettings {
    pub assets: PathBuf,
    pub output_width: u32,
    pub output_height: u32,
    pub sharpness: f32,
    pub sharpen: bool,
}

pub(super) fn failure(error: impl std::fmt::Display) -> Error {
    eprintln!("vk FSR scene: {error}");
    Error::Unsupported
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
        );
    }
}
