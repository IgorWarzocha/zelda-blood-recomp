//! One extent-specific history owner; recordings retain it through completion.
use super::{SceneSettings, camera::Camera, failure, motion::Motion};
use crate::{
    Error,
    gpu::game::{GameRenderer, SealedBatch},
};
use std::sync::{Arc, Mutex};

pub(super) struct Context {
    pub width: u32,
    pub height: u32,
    pub camera: Camera,
    pub motion: Motion,
    pub fsr: fsr::Upscaler,
    pub slots: [Option<SealedBatch>; 8],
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
        for format in [
            ash::vk::Format::R16G16_SFLOAT,
            ash::vk::Format::R16G16B16A16_SFLOAT,
        ] {
            let properties = logical.formats.format(format);
            if !properties.optimal_tiling_features.contains(
                ash::vk::FormatFeatureFlags::STORAGE_IMAGE
                    | ash::vk::FormatFeatureFlags::SAMPLED_IMAGE
                    | ash::vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
            ) {
                return Err(failure(
                    "scene optical flow requires sampled/linear/storage float images",
                ));
            }
        }
        let depth = logical.formats.format(ash::vk::Format::D32_SFLOAT);
        if !depth.optimal_tiling_features.contains(
            ash::vk::FormatFeatureFlags::SAMPLED_IMAGE
                | ash::vk::FormatFeatureFlags::TRANSFER_DST
                | ash::vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
        ) {
            return Err(failure(
                "scene motion requires linear-sampled, copyable D32 depth",
            ));
        }
        let owner: Arc<dyn Send + Sync> = renderer.lifetime.clone();
        // The shared renderer lifetime owns the exact loader/device used here.
        // Each recorded consumer additionally retains this Context until completion.
        let mut fsr = unsafe {
            fsr::Upscaler::from_device(
                renderer.loaded.instance().clone(),
                logical.device.clone(),
                renderer.adapter.physical,
                logical.family,
                enabled,
                owner,
            )
        }
        .map_err(failure)?;
        fsr.build(&fsr::Request {
            assets: settings.assets.clone(),
            ultra_performance: false,
            output_width: settings.output_width,
            output_height: settings.output_height,
        })
        .map_err(failure)?;
        let alignment = logical
            .limits
            .min_uniform_buffer_offset_alignment
            .max(logical.limits.min_storage_buffer_offset_alignment)
            .max(16);
        let camera = Camera::new(logical.device.clone(), &renderer.adapter.memory, alignment)?;
        let motion = Motion::new(
            logical.device.clone(),
            renderer.adapter.memory,
            width,
            height,
            alignment,
        )?;
        Ok(Arc::new(Mutex::new(Self {
            width,
            height,
            camera,
            motion,
            fsr,
            slots: std::array::from_fn(|_| None),
            next: 0,
            previous: None,
        })))
    }
}
