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
pub const TEMPORAL_CAPTURE_BYTES: u64 = 24;
pub const ORIGIN_CAMERA_CAPTURE_BYTES: u64 = TEMPORAL_CAPTURE_BYTES + CAMERA_BYTES;
pub const SLOTS: usize = 8;

pub struct SceneDevice<'a> {
    pub instance: &'a ash::Instance,
    pub device: &'a ash::Device,
    pub physical: vk::PhysicalDevice,
    pub family: u32,
    pub memory: &'a vk::PhysicalDeviceMemoryProperties,
    pub allocator: &'a crate::gpu::memory::DeviceAllocator,
    pub limits: &'a vk::PhysicalDeviceLimits,
    pub enabled: FsrFacts,
    pub owner: Arc<dyn Send + Sync>,
    pub compute_capture: Option<super::super::graphics::DeviceComputeCapture<'a>>,
    pub motion_readback: bool,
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
                gpu.allocator,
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
                gpu.motion_readback,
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

    /// Capture the actual GPU jitter/reset and previous-effective minus
    /// current jitter consumed by the motion path. Both are from camera.comp.
    ///
    /// # Safety
    /// This slot's ordered camera capture must precede this command. The
    /// private destination must allow TRANSFER_DST and hold the returned byte
    /// layout (24 temporal bytes, optionally followed by the raw camera).
    /// Caller owns destination lifetime and host release.
    pub unsafe fn copy_temporal_diagnostic(
        &self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        slot: usize,
        destination: vk::Buffer,
        raw_camera: bool,
    ) {
        let regions = [
            vk::BufferCopy::default()
                .src_offset(self.camera.temporal)
                .size(16),
            vk::BufferCopy::default()
                .src_offset(self.camera.constants + 36 * 4)
                .dst_offset(16)
                .size(8),
            vk::BufferCopy::default()
                .dst_offset(TEMPORAL_CAPTURE_BYTES)
                .size(CAMERA_BYTES),
        ];
        // camera.record already releases its GPU writes to all commands.
        let regions = &regions[..if raw_camera { 3 } else { 2 }];
        unsafe { device.cmd_copy_buffer(command, self.camera.buffer(slot), destination, regions) };
    }

    /// # Safety
    /// Motion readback must be enabled. The resolve must precede this copy
    /// on the same queue, before another scene overwrites the shared image.
    /// Destination has TRANSFER_DST and room for RG16F motion followed by
    /// the same extent's RGBA16F flow/rejection mask and captured D32 depth.
    /// Slot is the resolve's original captured depth owner.
    pub unsafe fn copy_motion_diagnostic(
        &self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        slot: usize,
        destination: vk::Buffer,
    ) {
        let motion = self.motion.motion();
        let flow = self.motion.flow();
        let depth = self.motion.depth(slot);
        // Motion's publication barrier already includes COPY/TRANSFER_READ.
        // Its next invocation orders reads before writes in sync::begin.
        let region = vk::BufferImageCopy::default()
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1),
            )
            .image_extent(vk::Extent3D {
                width: motion.width,
                height: motion.height,
                depth: 1,
            });
        unsafe {
            device.cmd_copy_image_to_buffer(
                command,
                motion.image,
                vk::ImageLayout::GENERAL,
                destination,
                &[region],
            );
            device.cmd_copy_image_to_buffer(
                command,
                flow.image,
                vk::ImageLayout::GENERAL,
                destination,
                &[region.buffer_offset(u64::from(motion.width) * u64::from(motion.height) * 4)],
            );
            device.cmd_copy_image_to_buffer(
                command,
                depth.image,
                vk::ImageLayout::GENERAL,
                destination,
                &[region
                    .buffer_offset(u64::from(motion.width) * u64::from(motion.height) * 12)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::DEPTH)
                            .layer_count(1),
                    )],
            );
        }
    }

    /// # Safety
    /// This scene's resolve immediately precedes the diagnostic in queue order.
    /// Destination owns two full-size packed RGBA16F planes through completion.
    pub unsafe fn copy_fsr_pass_diagnostic(
        &self,
        command: vk::CommandBuffer,
        destination: vk::Buffer,
    ) -> Result<(), Error> {
        if !self.settings.sharpen {
            return Err(failure(
                "pre-RCAS capture requires the sharpened resolve route",
            ));
        }
        unsafe { self.fsr.copy_quality_diagnostic(command, destination) }.map_err(failure)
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
        unsafe { self.resolve_observed(command, slot, color, output, reset, None) }
    }

    /// # Safety
    /// Same contract as resolve. Optional timestamps use three fresh queries
    /// from this queue's device, retained until physical completion.
    pub unsafe fn resolve_observed(
        &mut self,
        command: vk::CommandBuffer,
        slot: usize,
        color: vk::Image,
        output: (vk::Image, vk::ImageView),
        reset: bool,
        timing: Option<(&ash::Device, vk::QueryPool)>,
    ) -> Result<(), Error> {
        if slot >= SLOTS {
            return Err(failure("invalid scene resolve slot"));
        }
        let stamp = |index| {
            if let Some((device, pool)) = timing {
                unsafe {
                    if index == 0 {
                        device.cmd_reset_query_pool(command, pool, 0, 3);
                    }
                    device.cmd_write_timestamp2(
                        command,
                        vk::PipelineStageFlags2::ALL_COMMANDS,
                        pool,
                        index,
                    );
                }
            }
        };
        let buffer = self.camera.buffer(slot);
        stamp(0);
        self.motion.record(
            command,
            slot,
            color,
            &MotionCamera {
                buffer,
                offset: self.camera.constants,
            },
            reset,
        )?;
        stamp(1);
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
            .map_err(failure)?;
        stamp(2);
        Ok(())
    }
}
