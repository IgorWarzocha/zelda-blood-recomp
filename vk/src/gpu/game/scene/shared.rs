//! Scene kernels shared by both Vulkan command owners. Does not submit, wait,
//! classify guest draws, or acknowledge scene output.
use super::{
    SceneSettings,
    camera::Camera,
    failure,
    motion::{Motion, MotionCamera},
};
use crate::Error;
use ash::vk;
use std::sync::Arc;

pub use fsr::{Facts as FsrFacts, features, missing};

pub const CAMERA_BYTES: u64 = 21 * 16;
pub const SLOTS: usize = 8;

pub struct SceneDevice<'a> {
    pub instance: &'a ash::Instance,
    pub device: &'a ash::Device,
    pub physical: vk::PhysicalDevice,
    pub family: u32,
    pub memory: &'a vk::PhysicalDeviceMemoryProperties,
    pub limits: &'a vk::PhysicalDeviceLimits,
    pub enabled: FsrFacts,
    pub owner: Arc<dyn Send + Sync>,
    pub compute_capture: Option<super::super::graphics::DeviceComputeCapture<'a>>,
}

pub struct SceneGpu {
    camera: Camera,
    motion: Motion,
    fsr: fsr::Upscaler,
    push: ash::khr::push_descriptor::Device,
    input: [u32; 2],
    settings: SceneSettings,
}

#[derive(Clone, Copy)]
pub struct DepthCamera {
    pub depth: vk::Image,
    pub camera: vk::Buffer,
    pub camera_offset: u64,
}

#[derive(Clone, Copy)]
pub struct CameraStatus {
    pub buffer: vk::Buffer,
    pub offset: u64,
}

impl SceneGpu {
    pub fn check_assets(settings: &SceneSettings) -> Result<(), Error> {
        Self::check_settings(settings)?;
        fsr::load(
            &settings.assets,
            &fsr::asset_set(settings.output_width, settings.output_height, false),
        )
        .map_err(failure)?;
        Ok(())
    }

    fn check_settings(settings: &SceneSettings) -> Result<(), Error> {
        if settings.output_width == 0
            || settings.output_height == 0
            || settings.output_width > 3840
            || settings.output_height > 2160
            || !settings.sharpness.is_finite()
            || !(0.0..=1.0).contains(&settings.sharpness)
        {
            return Err(failure("unsupported FSR output extent or sharpness"));
        }
        Ok(())
    }

    /// # Safety
    /// All native devices/handles must refer to the same live Vulkan device.
    /// enabled attests actual enabled extensions/features, not a support query.
    pub unsafe fn new(
        gpu: SceneDevice<'_>,
        settings: &SceneSettings,
        input: [u32; 2],
    ) -> Result<Self, Error> {
        Self::check_settings(settings)?;
        if input[0] < 32
            || input[1] < 32
            || input[0] > settings.output_width
            || input[1] > settings.output_height
        {
            return Err(failure("FSR input extent exceeds its full canvas"));
        }
        for format in [vk::Format::R16G16_SFLOAT, vk::Format::R16G16B16A16_SFLOAT] {
            let properties = unsafe {
                gpu.instance
                    .get_physical_device_format_properties(gpu.physical, format)
            };
            if !properties.optimal_tiling_features.contains(
                vk::FormatFeatureFlags::STORAGE_IMAGE
                    | vk::FormatFeatureFlags::SAMPLED_IMAGE
                    | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
            ) {
                return Err(failure(
                    "scene motion requires sampled/linear/storage float images",
                ));
            }
        }
        let depth = unsafe {
            gpu.instance
                .get_physical_device_format_properties(gpu.physical, vk::Format::D32_SFLOAT)
        };
        if !depth.optimal_tiling_features.contains(
            vk::FormatFeatureFlags::SAMPLED_IMAGE
                | vk::FormatFeatureFlags::TRANSFER_DST
                | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
        ) {
            return Err(failure(
                "scene motion requires linear-sampled, copyable D32 depth",
            ));
        }
        let mut fsr = unsafe {
            fsr::Upscaler::from_device(
                gpu.instance.clone(),
                gpu.device.clone(),
                gpu.physical,
                gpu.family,
                gpu.enabled,
                gpu.owner,
            )
        }
        .map_err(failure)?;
        let request = fsr::Request {
            assets: settings.assets.clone(),
            ultra_performance: false,
            output_width: settings.output_width,
            output_height: settings.output_height,
        };
        if let Some(capture) = gpu.compute_capture {
            // The capture is borrowed from this renderer's enabled diagnostics.
            unsafe { fsr.build_captured(&request, &capture) }.map_err(failure)?;
        } else {
            fsr.build(&request).map_err(failure)?;
        }
        let alignment = gpu
            .limits
            .min_uniform_buffer_offset_alignment
            .max(gpu.limits.min_storage_buffer_offset_alignment)
            .max(16);
        Ok(Self {
            camera: Camera::new(
                gpu.device.clone(),
                gpu.memory,
                alignment,
                gpu.compute_capture
                    .map(|c| c.with_source("vk.scene_camera")),
            )?,
            motion: Motion::new(
                gpu.device.clone(),
                *gpu.memory,
                input[0],
                input[1],
                alignment,
                gpu.compute_capture,
            )?,
            push: ash::khr::push_descriptor::Device::new(gpu.instance, gpu.device),
            fsr,
            input,
            settings: settings.clone(),
        })
    }

    /// # Safety
    /// Caller owns this slot and orders the qualified whole D32 depth and
    /// CAMERA_BYTES original buffer interval before capture, retaining both.
    /// Native images use GENERAL. Previous raw camera must remain resident.
    /// If supplied, fault_bank is a live storage buffer at least 32 bytes
    /// long, with the monotonic fault count at byte offset four.
    pub unsafe fn capture(
        &mut self,
        command: vk::CommandBuffer,
        slot: usize,
        previous: Option<usize>,
        source: DepthCamera,
        reset: bool,
        fault_bank: Option<vk::Buffer>,
    ) -> Result<CameraStatus, Error> {
        if slot >= SLOTS || previous.is_some_and(|n| n >= SLOTS) {
            return Err(failure("invalid scene capture slot"));
        }
        self.camera.record(
            command,
            slot,
            previous,
            source.camera,
            source.camera_offset,
            self.input[0],
            self.input[1],
            reset,
            &self.push,
            fault_bank,
        );
        self.motion.capture_depth(command, slot, source.depth)?;
        Ok(self.status(slot))
    }

    pub(super) fn status(&self, slot: usize) -> CameraStatus {
        CameraStatus {
            buffer: self.camera.buffer(slot),
            offset: self.camera.status,
        }
    }

    /// # Safety
    /// Enqueue each capture and resolve exactly once in order on the same
    /// graphics/compute queue. Hold slot resources until physical completion.
    /// Caller has ordered the exact HDR input and full-canvas output in GENERAL.
    pub unsafe fn resolve(
        &mut self,
        command: vk::CommandBuffer,
        slot: usize,
        color: vk::Image,
        output: (vk::Image, vk::ImageView),
        reset: bool,
    ) -> Result<(), Error> {
        if slot >= SLOTS {
            return Err(failure("invalid scene resolve slot"));
        }
        let buffer = self.camera.buffer(slot);
        self.motion.record(
            command,
            slot,
            color,
            &MotionCamera {
                buffer,
                offset: self.camera.constants,
                stride: self.camera.stride,
            },
            reset,
        )?;
        self.fsr
            .record(&fsr::Frame {
                command,
                color: self.motion.color(),
                depth: self.motion.depth(slot),
                motion: self.motion.motion(),
                output: fsr::View {
                    image: output.0,
                    view: output.1,
                    width: self.settings.output_width,
                    height: self.settings.output_height,
                },
                render_width: self.input[0],
                render_height: self.input[1],
                temporal: Some(fsr::GpuTemporal {
                    buffer,
                    offset: self.camera.temporal,
                }),
                jitter: [0.0; 2],
                motion_scale: [1.0; 2],
                pre_exposure: 1.0,
                sharpness: self.settings.sharpness,
                sharpen: self.settings.sharpen,
                reset,
                auto_exposure: true,
                ultra_performance: false,
            })
            .map_err(failure)
    }
}
