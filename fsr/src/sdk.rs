//! Official SDK 2.4 Vulkan upscaling through the maintained Linux bridge.
mod abi;
mod session;

use self::abi::*;
use ash::vk::{self, Handle};
use std::{
    path::Path,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::Error;

pub mod features;

static ACTIVE: AtomicBool = AtomicBool::new(false);

struct Lease {
    reusable: bool,
}

impl Lease {
    fn acquire() -> Result<Self, Error> {
        ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| sdk_error("bridge permits one live SDK context per process"))?;
        Ok(Self { reusable: true })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.reusable {
            ACTIVE.store(false, Ordering::Release);
        }
    }
}

fn sdk_error(message: impl std::fmt::Display) -> Error {
    Error::Sdk(message.to_string())
}

/// Metadata from the actual image allocation. SDK registers whole 2D images,
/// not an arbitrary image view or a guessed format.
#[derive(Clone, Copy)]
pub struct SdkImage {
    image: vk::Image,
    description: FfxApiResourceDescription,
    usage: vk::ImageUsageFlags,
}

impl SdkImage {
    /// # Safety
    /// The create info describes the exact live allocation identified by image.
    /// Caller retains it, including all SDK consumers, until GPU completion.
    pub unsafe fn new(image: vk::Image, info: &vk::ImageCreateInfo<'_>) -> Result<Self, Error> {
        if image == vk::Image::null()
            || info.image_type != vk::ImageType::TYPE_2D
            || info.tiling != vk::ImageTiling::OPTIMAL
            || info.samples != vk::SampleCountFlags::TYPE_1
            || info.mip_levels != 1
            || info.array_layers != 1
            || info.extent.depth != 1
            || info.flags.intersects(
                vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::CUBE_COMPATIBLE,
            )
        {
            return Err(sdk_error(
                "SDK requires an unambiguous whole single-sample 2D image",
            ));
        }
        // The SDK's inline Vulkan resource helper is not an exported symbol.
        // Admit only the formats allocated by the scene and captured replay.
        let (format, mut usage) = match info.format {
            vk::Format::R16G16B16A16_SFLOAT => (FFX_API_SURFACE_FORMAT_R16G16B16A16_FLOAT, 0),
            vk::Format::R16G16_SFLOAT => (FFX_API_SURFACE_FORMAT_R16G16_FLOAT, 0),
            vk::Format::B10G11R11_UFLOAT_PACK32 => (FFX_API_SURFACE_FORMAT_R11G11B10_FLOAT, 0),
            vk::Format::D32_SFLOAT => (
                FFX_API_SURFACE_FORMAT_R32_FLOAT,
                FFX_API_RESOURCE_USAGE_DEPTHTARGET,
            ),
            _ => return Err(sdk_error("unsupported scene image format")),
        };
        if info.usage.contains(vk::ImageUsageFlags::STORAGE) {
            usage |= FFX_API_RESOURCE_USAGE_UAV;
        }
        Ok(Self {
            image,
            description: FfxApiResourceDescription {
                type_: FFX_API_RESOURCE_TYPE_TEXTURE2D,
                format,
                __bindgen_anon_1: FfxApiResourceDescription__bindgen_ty_1 {
                    width: info.extent.width,
                },
                __bindgen_anon_2: FfxApiResourceDescription__bindgen_ty_2 {
                    height: info.extent.height,
                },
                __bindgen_anon_3: FfxApiResourceDescription__bindgen_ty_3 { depth: 1 },
                mipCount: 1,
                flags: FFX_API_RESOURCE_FLAGS_NONE,
                usage,
            },
            usage: info.usage,
        })
    }

    pub fn image(self) -> vk::Image {
        self.image
    }

    pub fn size(self) -> [u32; 2] {
        let d = self.description;
        // Only the texture-width and texture-height members are assigned above.
        unsafe { [d.__bindgen_anon_1.width, d.__bindgen_anon_2.height] }
    }

    fn resource(self, state: u32) -> FfxApiResource {
        FfxApiResource {
            resource: self.image.as_raw() as usize as *mut _,
            description: self.description,
            state,
        }
    }
}

/// Exact packet produced by scene-camera.comp. No stale or invented camera values.
#[derive(Clone, Copy, Debug)]
pub struct SdkCamera {
    jitter: [f32; 2],
    reset: bool,
    fov_y: f32,
    near_plane: f32,
    far_plane: f32,
}

impl SdkCamera {
    pub const BYTES: usize = 28;

    pub fn from_packet(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != Self::BYTES {
            return Err(sdk_error("invalid camera packet length"));
        }
        let word = |i: usize| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        let f = |i| f32::from_bits(word(i));
        if word(6) != 1 || word(2) > 1 {
            return Err(sdk_error("GPU camera rejected"));
        }
        Self::new([f(0), f(1)], word(2) != 0, f(3), f(4), f(5))
    }

    pub fn new(
        jitter: [f32; 2],
        reset: bool,
        fov_y: f32,
        near_plane: f32,
        far_plane: f32,
    ) -> Result<Self, Error> {
        if !(jitter.into_iter().all(f32::is_finite)
            && 0.0 < fov_y
            && fov_y < std::f32::consts::PI
            && near_plane.is_finite()
            && far_plane.is_finite()
            && 0.0 < near_plane
            && near_plane < far_plane)
        {
            return Err(sdk_error("invalid SDK camera"));
        }
        Ok(Self {
            jitter,
            reset,
            fov_y,
            near_plane,
            far_plane,
        })
    }

    pub fn reset(self) -> bool {
        self.reset
    }

    /// Canonical words of the validated camera handoff. Diagnostic replay can
    /// compare exact floats without a second read of the GPU packet allocation.
    pub fn packet_words(self) -> [u32; 7] {
        [
            self.jitter[0].to_bits(),
            self.jitter[1].to_bits(),
            u32::from(self.reset),
            self.fov_y.to_bits(),
            self.near_plane.to_bits(),
            self.far_plane.to_bits(),
            1,
        ]
    }
}

/// Scene inputs with the exact camera packet published by the origin draw.
pub struct SdkFrame {
    pub command: vk::CommandBuffer,
    pub color: SdkImage,
    pub depth: SdkImage,
    pub motion: SdkImage,
    pub output: SdkImage,
    pub camera: SdkCamera,
    pub motion_scale: [f32; 2],
    pub meters_per_unit: f32,
    pub delta_ms: f32,
    pub pre_exposure: f32,
    pub sharpness: f32,
    pub sharpen: u32,
}

/// Borrow the renderer's existing native device. SDK owns its network,
/// pipelines, histories and per-effect allocations.
pub struct SdkUpscaler {
    context: ffxContext,
    bridge: &'static Bridge,
    render: [u32; 2],
    output: [u32; 2],
    poisoned: bool,
    lease: Lease,
    owner: Option<Arc<dyn Send + Sync>>,
}

// The pinned native bridge calls ensureThread on every API entry to establish
// Windows TEB/TLS. The process lease and &mut dispatch exclude concurrent SDK
// calls. The renderer must retain all GPU work through physical completion.
// Radeon qualification must exercise creation, dispatch and teardown on the
// renderer's actual worker threads.
unsafe impl Send for SdkUpscaler {}

impl SdkUpscaler {
    /// # Safety
    /// The native library and DLLs must be trusted. The device, physical
    /// device, and instance must match. The owner pins the Vulkan loader and
    /// logical device. The caller attests all provider-required extensions
    /// and features were actually enabled. Retire all SDK GPU work before
    /// destruction. No concurrent SDK contexts/callback sets are supported.
    pub unsafe fn from_device(
        directory: &Path,
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        device: vk::Device,
        render: [u32; 2],
        output: [u32; 2],
        owner: Arc<dyn Send + Sync>,
    ) -> Result<Self, Error> {
        if device.is_null()
            || physical.is_null()
            || render.contains(&0)
            || render[0] > output[0]
            || render[1] > output[1]
        {
            return Err(sdk_error("invalid SDK device or extent"));
        }
        let lease = Lease::acquire()?;
        let bridge = session::load(directory)?;
        let device_context = VkDeviceContext {
            vkDevice: device,
            vkPhysicalDevice: physical,
            vkDeviceProcAddr: Some(instance.fp_v1_0().get_device_proc_addr),
        };
        let mut result = Self {
            context: null_mut(),
            bridge,
            render,
            output,
            poisoned: false,
            lease,
            owner: Some(owner),
        };
        session::create(bridge, device_context, render, output, &mut result.context)?;
        if result.context.is_null() {
            return Err(sdk_error("null SDK context"));
        }
        session::qualify(bridge, &mut result.context)?;
        Ok(result)
    }

    /// # Safety
    /// The command buffer is recording on this device. Caller has ordered
    /// whole input images into shader-read-only layouts and the output into
    /// GENERAL, orders the previous context's history operations, and retains
    /// all resources until actual completion. Caller transitions output for
    /// its next use and must discard the command buffer after a failed dispatch.
    /// The bridge's SDK records into this command buffer; no submission here.
    pub unsafe fn record(&mut self, frame: &SdkFrame) -> Result<(), Error> {
        if self.poisoned {
            return Err(sdk_error(
                "failed SDK dispatch; retire and recreate context",
            ));
        }
        let inputs = [frame.color, frame.depth, frame.motion];
        if frame.command.is_null()
            || !inputs.iter().all(|image| {
                image.size() == self.render
                    && image.usage.contains(vk::ImageUsageFlags::SAMPLED)
                    && image.image != frame.output.image
            })
            || frame.depth.description.usage & FFX_API_RESOURCE_USAGE_DEPTHTARGET == 0
            || frame.output.size() != self.output
            || !frame.output.usage.contains(vk::ImageUsageFlags::STORAGE)
        {
            return Err(sdk_error("SDK scene images do not match the context"));
        }
        if !frame.motion_scale.into_iter().all(f32::is_finite)
            || ![frame.meters_per_unit, frame.delta_ms, frame.pre_exposure]
                .into_iter()
                .all(|v| v.is_finite() && v > 0.0)
            || !(0.0..=1.0).contains(&frame.sharpness)
        {
            return Err(sdk_error("invalid SDK dispatch constants"));
        }
        let read = FFX_API_RESOURCE_STATE_COMPUTE_READ;
        let [x, y] = frame.camera.jitter;
        let [mx, my] = frame.motion_scale;
        let mut dispatch = ffxDispatchDescUpscale {
            header: session::header(DISPATCH),
            commandList: frame.command.as_raw() as usize as *mut _,
            color: frame.color.resource(read),
            depth: frame.depth.resource(read),
            motionVectors: frame.motion.resource(read),
            output: frame
                .output
                .resource(FFX_API_RESOURCE_STATE_UNORDERED_ACCESS),
            jitterOffset: FfxApiFloatCoords2D { x, y },
            motionVectorScale: FfxApiFloatCoords2D { x: mx, y: my },
            renderSize: session::dimensions(self.render),
            upscaleSize: session::dimensions(self.output),
            enableSharpening: frame.sharpen != 0,
            sharpness: frame.sharpness,
            frameTimeDelta: frame.delta_ms,
            preExposure: frame.pre_exposure,
            reset: frame.camera.reset,
            cameraNear: frame.camera.near_plane,
            cameraFar: frame.camera.far_plane,
            cameraFovAngleVertical: frame.camera.fov_y,
            viewSpaceToMetersFactor: frame.meters_per_unit,
            ..Default::default()
        };
        let mut context = self.context;
        let result = session::status("dispatch", unsafe {
            (self.bridge.ffxDispatch)(&mut context, (&raw mut dispatch).cast())
        });
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }
}

impl Drop for SdkUpscaler {
    fn drop(&mut self) {
        if self.context.is_null() {
            return;
        }
        let code = unsafe { (self.bridge.ffxDestroyContext)(&mut self.context, null()) };
        if let Err(error) = session::status("destroy context", code) {
            // The bridge's state may still contain this context. Do not admit
            // a second context or tear down its device.
            self.lease.reusable = false;
            std::mem::forget(self.owner.take());
            eprintln!("{error}");
        }
    }
}
