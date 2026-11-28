//! Scene kernels owned by the NVN renderer. Does not submit, wait,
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

pub use fsr::sdk::{SdkCamera, SdkImage};
use fsr::sdk::{SdkFrame, SdkUpscaler};
pub use fsr::{Facts as FsrFacts, features, missing};

pub const CAMERA_BYTES: u64 = 21 * 16;
pub const TEMPORAL_CAPTURE_BYTES: u64 = 24;
pub const ORIGIN_CAMERA_CAPTURE_BYTES: u64 = TEMPORAL_CAPTURE_BYTES + CAMERA_BYTES;
pub const SLOTS: usize = 8;

pub struct SceneDevice<'a> {
    pub instance: &'a ash::Instance,
    pub device: &'a ash::Device,
    pub physical: vk::PhysicalDevice,
    pub allocator: &'a crate::gpu::memory::DeviceAllocator,
    pub limits: &'a vk::PhysicalDeviceLimits,
    pub enabled: FsrFacts,
    pub owner: Arc<dyn Send + Sync>,
    pub compute_capture: Option<super::super::graphics::DeviceComputeCapture<'a>>,
    pub motion_readback: bool,
}

pub struct SceneGpu {
    // SDK-created views of scene inputs are destroyed before their images.
    fsr: SdkUpscaler,
    camera: Camera,
    motion: Motion,
    device: ash::Device,
    last_dispatch: Option<std::time::Instant>,
    metres_per_unit: f32,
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

impl SceneGpu {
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
        if let Some(reason) = missing(&gpu.enabled) {
            return Err(failure(reason));
        }
        // The public SDK defaults to one metre per scene unit. Zelda's actual
        // unit scale should be checked against Radeon captures.
        let metres_per_unit: f32 = match std::env::var("ZELDA_FSR_METRES_PER_UNIT") {
            Ok(v) => v.parse().map_err(failure)?,
            Err(std::env::VarError::NotPresent) => 1.0,
            Err(e) => return Err(failure(e)),
        };
        if !metres_per_unit.is_finite() || metres_per_unit <= 0.0 {
            return Err(failure("invalid FSR metres-per-unit"));
        }
        let fsr = unsafe {
            SdkUpscaler::from_device(
                &settings.assets,
                gpu.instance,
                gpu.physical,
                gpu.device.handle(),
                input,
                [settings.output_width, settings.output_height],
                gpu.owner,
            )
        }
        .map_err(failure)?;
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
                gpu.allocator,
                input[0],
                input[1],
                alignment,
                gpu.compute_capture,
                gpu.motion_readback,
            )?,
            push: ash::khr::push_descriptor::Device::new(gpu.instance, gpu.device),
            fsr,
            device: gpu.device.clone(),
            last_dispatch: None,
            metres_per_unit,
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
    ) -> Result<(), Error> {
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
        Ok(())
    }

    /// Publish the SDK's small camera packet from the existing origin dispatch.
    /// The destination is retained by the same frame slot; no submission here.
    ///
    /// # Safety
    /// The caller has recorded capture and owns a 28-byte transfer destination.
    pub unsafe fn copy_sdk_camera(
        &self,
        command: vk::CommandBuffer,
        slot: usize,
        destination: vk::Buffer,
    ) {
        unsafe {
            self.device.cmd_copy_buffer(
                command,
                self.camera.buffer(slot),
                destination,
                &[vk::BufferCopy::default()
                    .src_offset(self.camera.temporal)
                    .size(SdkCamera::BYTES as u64)],
            )
        };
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
    /// Enqueue each capture and resolve exactly once in order on the same
    /// graphics/compute queue. Hold slot resources until physical completion.
    /// Caller has ordered the exact HDR input and full-canvas output in GENERAL.
    /// Optional timestamps use three fresh queries retained through completion.
    pub unsafe fn resolve_observed(
        &mut self,
        command: vk::CommandBuffer,
        slot: usize,
        color: vk::Image,
        output: SdkImage,
        camera: SdkCamera,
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
            camera.reset(),
        )?;
        stamp(1);
        let inputs = [
            self.motion.color(),
            self.motion.depth(slot),
            self.motion.motion(),
        ];
        let sdk = inputs.map(|image| image.sdk());
        // The SDK registers COMPUTE_READ inputs in SHADER_READ_ONLY_OPTIMAL.
        // Return them to GENERAL after dispatch; the motion and capture owners
        // continue to use GENERAL. The SDK returns output in GENERAL.
        let transition = |into_sdk: bool| {
            let (src_stage, src_access, dst_stage, dst_access, old_layout, new_layout) = if into_sdk
            {
                (
                    vk::PipelineStageFlags2::COMPUTE_SHADER | vk::PipelineStageFlags2::COPY,
                    vk::AccessFlags2::SHADER_STORAGE_WRITE | vk::AccessFlags2::TRANSFER_WRITE,
                    vk::PipelineStageFlags2::COMPUTE_SHADER,
                    vk::AccessFlags2::SHADER_SAMPLED_READ,
                    vk::ImageLayout::GENERAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
            } else {
                (
                    vk::PipelineStageFlags2::COMPUTE_SHADER,
                    vk::AccessFlags2::NONE,
                    vk::PipelineStageFlags2::COMPUTE_SHADER | vk::PipelineStageFlags2::COPY,
                    vk::AccessFlags2::SHADER_READ
                        | vk::AccessFlags2::SHADER_WRITE
                        | vk::AccessFlags2::TRANSFER_READ
                        | vk::AccessFlags2::TRANSFER_WRITE,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::ImageLayout::GENERAL,
                )
            };
            let barriers = inputs.map(|image| {
                vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(src_stage)
                    .src_access_mask(src_access)
                    .dst_stage_mask(dst_stage)
                    .dst_access_mask(dst_access)
                    .old_layout(old_layout)
                    .new_layout(new_layout)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(image.image)
                    .subresource_range(image.range())
            });
            unsafe {
                self.device.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().image_memory_barriers(&barriers),
                )
            };
        };
        transition(true);
        // The provider's own persistent history needs ordering across dispatches,
        // including SDK clear/copy jobs on reset or history-update frames.
        super::barrier(
            &self.device,
            command,
            vk::PipelineStageFlags2::COMPUTE_SHADER | vk::PipelineStageFlags2::ALL_TRANSFER,
            vk::AccessFlags2::SHADER_WRITE | vk::AccessFlags2::TRANSFER_WRITE,
            vk::PipelineStageFlags2::COMPUTE_SHADER | vk::PipelineStageFlags2::ALL_TRANSFER,
            vk::AccessFlags2::SHADER_READ
                | vk::AccessFlags2::SHADER_WRITE
                | vk::AccessFlags2::TRANSFER_READ
                | vk::AccessFlags2::TRANSFER_WRITE,
        );
        let now = std::time::Instant::now();
        let delta_ms = self.last_dispatch.map_or(1000.0 / 60.0, |last| {
            (now.duration_since(last).as_secs_f32() * 1000.0).max(0.001)
        });
        let frame = SdkFrame {
            command,
            color: sdk[0],
            depth: sdk[1],
            motion: sdk[2],
            output,
            camera,
            motion_scale: [1.0; 2],
            meters_per_unit: self.metres_per_unit,
            delta_ms,
            pre_exposure: 1.0,
            sharpness: self.settings.sharpness,
            sharpen: u32::from(self.settings.sharpen),
        };
        unsafe { self.fsr.record(&frame) }.map_err(failure)?;
        self.last_dispatch = Some(now);
        transition(false);
        stamp(2);
        Ok(())
    }
}
