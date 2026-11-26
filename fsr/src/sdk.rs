//! Official SDK 2.4 Vulkan upscaling through the pinned native Linux bridge.
//! Native SDK adapter; scene camera values originate from the ordered GPU capture.
use ash::vk::{self, Handle};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::Error;

pub mod features;

type Create = unsafe extern "C" fn(
    *const c_char,
    u64,
    u64,
    vk::PFN_vkGetDeviceProcAddr,
    u32,
    u32,
    u32,
    u32,
    u32,
    *mut *mut c_void,
) -> u32;
type Record = unsafe extern "C" fn(*mut c_void, *const SdkFrame) -> u32;
type RecordGpu = unsafe extern "C" fn(*mut c_void, *const SdkFrame, *const SdkGpuCamera) -> u32;
type Destroy = unsafe extern "C" fn(*mut c_void) -> u32;
type LastError = unsafe extern "C" fn() -> *const c_char;

struct Loaded {
    // The bridge has process-global DLLs, thunks and callback storage.
    // Never unload its code while its Windows runtime may retain pointers.
    _library: Library,
    path: PathBuf,
    dlls: PathBuf,
    create: Create,
    record: Record,
    record_gpu: RecordGpu,
    destroy: Destroy,
    error: LastError,
}

static LIBRARY: OnceLock<Loaded> = OnceLock::new();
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

impl Loaded {
    fn open(path: &Path, dlls: &Path) -> Result<&'static Self, Error> {
        let path = path.canonicalize().map_err(sdk_error)?;
        let dlls = dlls.canonicalize().map_err(sdk_error)?;
        if let Some(loaded) = LIBRARY.get() {
            if path != loaded.path || dlls != loaded.dlls {
                return Err(sdk_error(
                    "bridge and DLL directory are fixed for this process",
                ));
            }
            return Ok(loaded);
        }
        for name in [
            "amd_fidelityfx_loader_vk.dll",
            "amd_fidelityfx_upscaler_vk.dll",
        ] {
            if !dlls.join(name).is_file() {
                return Err(sdk_error(format!("missing {}", dlls.join(name).display())));
            }
        }
        // SAFETY: caller is responsible for trusting the native library.
        let library = unsafe { Library::new(&path) }.map_err(sdk_error)?;
        let loaded = unsafe {
            Self {
                create: *library.get(b"zelda_fsr_sdk_create\0").map_err(sdk_error)?,
                record: *library.get(b"zelda_fsr_sdk_record\0").map_err(sdk_error)?,
                record_gpu: *library.get(b"zelda_fsr_sdk_record_gpu\0").map_err(sdk_error)?,
                destroy: *library.get(b"zelda_fsr_sdk_destroy\0").map_err(sdk_error)?,
                error: *library.get(b"zelda_fsr_sdk_error\0").map_err(sdk_error)?,
                _library: library,
                path,
                dlls,
            }
        };
        // The exclusive context lease serializes initialization.
        LIBRARY
            .set(loaded)
            .map_err(|_| sdk_error("bridge already loaded"))?;
        LIBRARY
            .get()
            .ok_or_else(|| sdk_error("bridge initialization failed"))
    }

    fn failure(&self, code: u32) -> Error {
        let detail = unsafe {
            let ptr = (self.error)();
            if ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        };
        sdk_error(format!("{detail} (code {code})"))
    }
}

/// Metadata from the actual image allocation. SDK registers whole 2D images,
/// not an arbitrary image view or a guessed format.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SdkImage {
    image: u64,
    format: u32,
    width: u32,
    height: u32,
    usage: u32,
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
        Ok(Self {
            image: image.as_raw(),
            format: info.format.as_raw() as u32,
            width: info.extent.width,
            height: info.extent.height,
            usage: info.usage.as_raw(),
        })
    }

    pub fn image(self) -> vk::Image { vk::Image::from_raw(self.image) }

    pub fn size(self) -> [u32; 2] {
        [self.width, self.height]
    }
}

/// Exact packet produced by scene-camera.comp. No stale or invented camera values.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SdkCamera {
    pub jitter: [f32; 2],
    pub reset: u32,
    pub fov_y: f32,
    pub near_plane: f32,
    pub far_plane: f32,
    pub valid: u32,
}

impl SdkCamera {
    /// Invalid host placeholder; only the explicit GPU-camera ABI may use it.
    pub fn gpu_placeholder() -> Self { Self { jitter: [0.0; 2], reset: 0, fov_y: 0.0, near_plane: 0.0, far_plane: 0.0, valid: 0 } }
    pub const BYTES: usize = 28;

    pub fn from_packet(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != Self::BYTES {
            return Err(sdk_error("invalid camera packet length"));
        }
        let word = |i: usize| u32::from_le_bytes(bytes[i*4..i*4+4].try_into().unwrap());
        let f = |i| f32::from_bits(word(i));
        let packet = Self {
            jitter: [f(0), f(1)], reset: word(2), fov_y: f(3),
            near_plane: f(4), far_plane: f(5), valid: word(6),
        };
        if packet.valid != 1 || packet.reset > 1 ||
            !packet.jitter.into_iter().all(f32::is_finite) ||
            !(0.0 < packet.fov_y && packet.fov_y < std::f32::consts::PI) ||
            !(packet.near_plane.is_finite() && packet.far_plane.is_finite()
                && 0.0 < packet.near_plane && packet.near_plane < packet.far_plane) {
            return Err(sdk_error("GPU camera rejected"));
        }
        Ok(packet)
    }
}

/// The same camera packet remains in a GPU buffer in the experimental path.
/// The owning renderer must retire the slot before reuse.
#[repr(C)]
pub struct SdkGpuCamera {
    pub buffer: vk::Buffer,
    pub offset: u64,
    pub slot: u32,
    pub epoch_reset: u32,
}
const _: () = assert!(std::mem::size_of::<SdkGpuCamera>() == 24);

/// The adapter consumes one exact camera packet as its dispatch input.
#[repr(C)]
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

const _: () = assert!(std::mem::size_of::<SdkImage>() == 24);
const _: () = assert!(std::mem::size_of::<SdkCamera>() == SdkCamera::BYTES);
const _: () = assert!(std::mem::size_of::<SdkFrame>() == 160);
const _: () = assert!(std::mem::offset_of!(SdkFrame, camera) == 104);
const _: () = assert!(std::mem::offset_of!(SdkFrame, sharpen) == 156);

/// Borrow the renderer's existing native device. SDK owns its network,
/// pipelines, histories and per-effect allocations.
pub struct SdkUpscaler {
    context: NonNull<c_void>,
    loaded: &'static Loaded,
    render: [u32; 2],
    output: [u32; 2],
    poisoned: bool,
    gpu_camera: bool,
    lease: Lease,
    _owner: Arc<dyn Send + Sync>,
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
        library: &Path,
        dlls: &Path,
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        device: vk::Device,
        render: [u32; 2],
        output: [u32; 2],
        owner: Arc<dyn Send + Sync>,
    ) -> Result<Self, Error> {
        let lease = Lease::acquire()?;
        let gpu_camera = std::env::var_os("ZELDA_FSR_GPU_CAMERA_EXPERIMENT").is_some_and(|v| v == "1");
        let loaded = Loaded::open(library, dlls)?;
        let directory = CString::new(loaded.dlls.as_os_str().as_bytes()).map_err(sdk_error)?;
        let mut context = std::ptr::null_mut();
        let result = unsafe {
            (loaded.create)(
                directory.as_ptr(),
                device.as_raw(),
                physical.as_raw(),
                instance.fp_v1_0().get_device_proc_addr,
                render[0],
                render[1],
                output[0],
                output[1],
                u32::from(gpu_camera),
                &mut context,
            )
        };
        if result != 0 {
            return Err(loaded.failure(result));
        }
        let context = NonNull::new(context).ok_or_else(|| sdk_error("null SDK context"))?;
        Ok(Self {
            context,
            loaded,
            render,
            output,
            poisoned: false,
            gpu_camera,
            lease,
            _owner: owner,
        })
    }

    /// # Safety
    /// The command buffer is recording on this device. Caller has ordered
    /// whole input images into shader-read-only layouts and the output into
    /// GENERAL, orders the previous context's history operations, and retains
    /// all resources until actual completion. Caller transitions output for
    /// its next use and must discard the command buffer after a failed dispatch.
    /// The bridge's SDK records into this command buffer; no submission here.
    pub unsafe fn record(&mut self, frame: &SdkFrame) -> Result<(), Error> {
        unsafe { self.record_inner(frame, None) }
    }

    pub fn gpu_camera(&self) -> bool { self.gpu_camera }

    /// # Safety
    /// As record(), plus the GPU packet's 32 bytes are released to COPY,
    /// retained, and immutable through this slot's actual completion.
    /// Qualification-only until actual FSR 4.1.2 camera/reset behavior passes.
    pub unsafe fn record_gpu(&mut self, frame: &SdkFrame, camera: &SdkGpuCamera) -> Result<(), Error> {
        unsafe { self.record_inner(frame, Some(camera)) }
    }

    unsafe fn record_inner(&mut self, frame: &SdkFrame, gpu: Option<&SdkGpuCamera>) -> Result<(), Error> {
        if self.gpu_camera != gpu.is_some() { return Err(sdk_error("SDK camera ABI mode mismatch")); }
        if self.poisoned {
            return Err(sdk_error(
                "failed SDK dispatch; retire and recreate context",
            ));
        }
        if frame.color.size() != self.render || frame.output.size() != self.output {
            return Err(sdk_error(
                "SDK render/output extent changed; retire and recreate context",
            ));
        }
        let result = unsafe {
            match gpu {
                Some(camera) => (self.loaded.record_gpu)(self.context.as_ptr(), frame, camera),
                None => (self.loaded.record)(self.context.as_ptr(), frame),
            }
        };
        if result != 0 {
            self.poisoned = true;
            return Err(self.loaded.failure(result));
        }
        Ok(())
    }
}

impl Drop for SdkUpscaler {
    fn drop(&mut self) {
        let result = unsafe { (self.loaded.destroy)(self.context.as_ptr()) };
        if result != 0 {
            // The bridge's state may still contain this context. Do not admit
            // a second context on the same process-global thunk table.
            self.lease.reusable = false;
            eprintln!("{}", self.loaded.failure(result));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet() -> [u8; SdkCamera::BYTES] {
        let words = [0.25f32.to_bits(), (-0.5f32).to_bits(), 1, 1.0f32.to_bits(),
                     0.1f32.to_bits(), 100.0f32.to_bits(), 1];
        let mut bytes = [0; SdkCamera::BYTES];
        for (dst, word) in bytes.chunks_exact_mut(4).zip(words) {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }
    #[test]
    fn packet_uses_actual_camera_cut_and_projection() {
        let c = SdkCamera::from_packet(&packet()).unwrap();
        assert_eq!(c.jitter, [0.25, -0.5]);
        assert_eq!(c.reset, 1);
        assert_eq!(c.near_plane, 0.1);
        assert_eq!(c.far_plane, 100.0);
    }
    #[test]
    fn packet_rejects_invalid_camera() {
        let mut p = packet();
        p[24..28].copy_from_slice(&0u32.to_le_bytes());
        assert!(SdkCamera::from_packet(&p).is_err());
        p = packet();
        p[0..4].copy_from_slice(&f32::NAN.to_bits().to_le_bytes());
        assert!(SdkCamera::from_packet(&p).is_err());
        assert!(SdkCamera::from_packet(&p[..16]).is_err());
    }
}
