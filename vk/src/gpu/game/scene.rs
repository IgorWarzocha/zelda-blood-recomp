//! Real scene reconstruction, independent of WSI, movies and UI composition.
mod camera;
mod capture;
mod context;
mod motion;
mod output;
mod resolve;

use super::{GameRenderer, RecordedBufferReadback, SealedBatch};
use crate::Error;
use ash::vk;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct SceneSettings {
    pub assets: PathBuf,
    pub output_width: u32,
    pub output_height: u32,
    pub sharpness: f32,
    pub sharpen: bool,
}

#[derive(Clone, Copy)]
pub struct SceneCamera {
    pub buffer: u64,
    pub offset: u64,
}
#[derive(Clone, Copy)]
pub struct SceneOutput {
    pub image: u64,
    pub view: u64,
}

pub struct RecordedScene {
    pub status: RecordedBufferReadback,
    pub sealed: SealedBatch,
}

pub(super) struct Scene {
    settings: SceneSettings,
    context: Option<Arc<Mutex<context::Context>>>,
    pending: Option<Pending>,
    resolved: u64,
}

struct Pending {
    context: Arc<Mutex<context::Context>>,
    frame: u64,
    slot: usize,
    reset: bool,
}

pub(super) fn failure(error: impl std::fmt::Display) -> Error {
    eprintln!("vk FSR scene: {error}");
    Error::Unsupported
}

pub(super) fn barrier(device: &ash::Device, command: vk::CommandBuffer) {
    let memory = vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE);
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().memory_barriers(&[memory]),
        );
    }
}

impl GameRenderer {
    /// Configure before guest execution. Support is checked on this logical
    /// device, not inferred from assets or the name of the adapter.
    pub fn configure_scene(&mut self, settings: Option<SceneSettings>) -> Result<(), Error> {
        if self.scene.is_some() {
            return Err(Error::Phase);
        }
        if let Some(settings) = settings {
            if self.logical.fsr.is_none()
                || settings.output_width == 0
                || settings.output_height == 0
                || settings.output_width > 3840
                || settings.output_height > 2160
                || !settings.sharpness.is_finite()
                || !(0.0..=1.0).contains(&settings.sharpness)
            {
                return Err(failure("unsupported device, output extent or sharpness"));
            }
            // Asset validation is a startup boundary even if no scene is drawn.
            fsr::load(
                &settings.assets,
                &fsr::asset_set(settings.output_width, settings.output_height, false),
            )
            .map_err(failure)?;
            eprintln!(
                "vk FSR scene: armed {}x{} output; waiting for exact HDR/depth/camera and a qualified full-canvas consumer; movies/UI remain unfiltered",
                settings.output_width, settings.output_height
            );
            self.scene = Some(Scene {
                settings,
                context: None,
                pending: None,
                resolved: 0,
            });
        }
        Ok(())
    }

    pub fn scene_enabled(&self) -> bool {
        self.scene.is_some()
    }
}
