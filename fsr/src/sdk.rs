//! Official SDK 2.4 Vulkan upscaling through the pinned native Linux bridge.
//! Requires actual host-visible camera scalars. The GPU-temporal scene route
//! remains until its owner can provide those scalars without synchronous readback.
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
    *mut *mut c_void,
) -> u32;
type Record = unsafe extern "C" fn(*mut c_void, *const SdkFrame) -> u32;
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

    fn size(self) -> [u32; 2] {
        [self.width, self.height]
    }
}

/// Native SDK dispatch values. All temporal and camera scalars must describe
/// this exact scene; no stale previous-frame jitter or guessed camera cut.
/// Reset/sharpen are C ABI integers (0 or 1).
#[repr(C)]
pub struct SdkFrame {
    pub command: vk::CommandBuffer,
    pub color: SdkImage,
    pub depth: SdkImage,
    pub motion: SdkImage,
    pub output: SdkImage,
    pub jitter: [f32; 2],
    pub motion_scale: [f32; 2],
    pub near_plane: f32,
    pub far_plane: f32,
    pub fov_y: f32,
    pub meters_per_unit: f32,
    pub delta_ms: f32,
    pub pre_exposure: f32,
    pub sharpness: f32,
    pub reset: u32,
    pub sharpen: u32,
}

const _: () = assert!(std::mem::size_of::<SdkImage>() == 24);
const _: () = assert!(std::mem::size_of::<SdkFrame>() == 160);
const _: () = assert!(std::mem::offset_of!(SdkFrame, jitter) == 104);
const _: () = assert!(std::mem::offset_of!(SdkFrame, reset) == 148);

/// Borrow the renderer's existing native device. SDK owns its network,
/// pipelines, histories and per-effect allocations.
pub struct SdkUpscaler {
    context: NonNull<c_void>,
    loaded: &'static Loaded,
    render: [u32; 2],
    output: [u32; 2],
    poisoned: bool,
    lease: Lease,
    _owner: Arc<dyn Send + Sync>,
}

// Keep the context on its creating thread until the upstream bridge's
// Windows runtime and callbacks have been qualified across worker threads.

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
        let result = unsafe { (self.loaded.record)(self.context.as_ptr(), frame) };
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
