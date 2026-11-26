//! One extent-specific history owner; recordings retain it through completion.
use super::{
    SceneSettings, failure,
    shared::{SLOTS, SceneDevice, SceneGpu},
};
use crate::{
    Error,
    gpu::game::{GameRenderer, SealedBatch},
};
use std::sync::{Arc, Mutex};

pub(super) struct Context {
    pub width: u32,
    pub height: u32,
    pub kernels: SceneGpu,
    pub slots: [Option<SealedBatch>; SLOTS],
    pub next: usize,
    pub previous: Option<(usize, u64)>,
}

impl Context {
    pub fn new(
        renderer: &GameRenderer,
        settings: &SceneSettings,
        width: u32,
        height: u32,
    ) -> Result<Arc<Mutex<Self>>, Error> {
        let logical = &renderer.logical;
        let enabled = logical
            .fsr
            .clone()
            .ok_or_else(|| failure("required FSR features were not enabled"))?;
        if logical.core_features.shader_storage_image_extended_formats == 0 {
            return Err(failure(
                "scene motion requires shaderStorageImageExtendedFormats",
            ));
        }
        let kernels = unsafe {
            SceneGpu::new(
                SceneDevice {
                    instance: renderer.loaded.instance(),
                    device: &logical.device,
                    physical: renderer.adapter.physical,
                    family: logical.family,
                    memory: &renderer.adapter.memory,
                    allocator: &logical.allocator,
                    limits: &logical.limits,
                    enabled,
                    owner: renderer.lifetime.clone(),
                    motion_readback: false,
                    compute_capture: super::super::graphics::DeviceComputeCapture::new(
                        logical.pipeline_capture.as_ref(),
                        None,
                        "vk.scene",
                    ),
                },
                settings,
                [width, height],
            )
        }?;
        Ok(Arc::new(Mutex::new(Self {
            width,
            height,
            kernels,
            slots: std::array::from_fn(|_| None),
            next: 0,
            previous: None,
        })))
    }
}
