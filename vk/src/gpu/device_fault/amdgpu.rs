//! Linux AMDGPU context ABI: an idle observer detects global resets without
//! submitting work. RADV 26.2's KHR reports cover GPUVM faults/OpAbort, not hangs.
use ash::vk;
use std::{
    fs::{File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        raw::c_ulong,
        unix::fs::{FileTypeExt, MetadataExt},
    },
};

// DRM_IOWR(DRM_COMMAND_BASE + DRM_AMDGPU_CTX, union drm_amdgpu_ctx),
// verified against libdrm/amdgpu_drm.h. Both input and output are 16 bytes.
const CONTEXT_IOCTL: c_ulong = 0xc010_6442;
const RESET: u64 = 1;
const VRAM_LOST: u64 = 2;
const RESET_IN_PROGRESS: u64 = 1 << 5;
pub(super) const INVALID_WRITES: u64 = RESET | VRAM_LOST | RESET_IN_PROGRESS;

#[repr(C)]
#[derive(Clone, Copy)]
struct Input {
    operation: u32,
    flags: u32,
    context: u32,
    priority: i32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct State {
    flags: u64,
    hangs: u32,
    reset_status: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Allocation {
    context: u32,
    padding: u32,
}
#[repr(C)]
union Request {
    input: Input,
    state: State,
    allocation: Allocation,
}

unsafe extern "C" {
    fn ioctl(fd: i32, request: c_ulong, ...) -> i32;
}

pub(super) struct Observer {
    file: File,
    context: u32,
}

impl Observer {
    pub(super) fn open(instance: &ash::Instance, physical: vk::PhysicalDevice) -> io::Result<Self> {
        let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
        unsafe {
            instance.get_physical_device_properties2(
                physical,
                &mut vk::PhysicalDeviceProperties2::default().push_next(&mut drm),
            )
        };
        if drm.has_render == 0 {
            return Err(io::Error::other(
                "selected Vulkan device has no render node",
            ));
        }
        let major = u32::try_from(drm.render_major)
            .map_err(|_| io::Error::other("invalid DRM render major"))? as u64;
        let minor = u32::try_from(drm.render_minor)
            .map_err(|_| io::Error::other("invalid DRM render minor"))? as u64;
        let path = format!("/dev/dri/renderD{minor}");
        let file = OpenOptions::new().read(true).write(true).open(&path)?;
        let metadata = file.metadata()?;
        let expected = (minor & 0xff)
            | ((major & 0xfff) << 8)
            | ((minor & !0xff) << 12)
            | ((major & !0xfff) << 32);
        if !metadata.file_type().is_char_device() || metadata.rdev() != expected {
            return Err(io::Error::other(
                "DRM render node identity differs from selected Vulkan device",
            ));
        }
        let mut request = Request {
            input: Input {
                operation: 1,
                flags: 0,
                context: 0,
                priority: 0,
            },
        };
        Self::request(&file, &mut request)?;
        let observer = Self {
            file,
            context: unsafe { request.allocation.context },
        };
        let flags = observer.flags()?;
        eprintln!(
            "vk: AMDGPU reset observer armed node={path} context={} flags={flags:#x}; observer submits no jobs, QUERY_STATE2 tracks global reset/VRAM loss since context creation",
            observer.context
        );
        Ok(observer)
    }

    pub(super) fn flags(&self) -> io::Result<u64> {
        // QUERY_STATE2 compares the context's creation reset counter against
        // the device counter; unlike QUERY_STATE, reading it does not clear it.
        let mut request = Request {
            input: Input {
                operation: 4,
                flags: 0,
                context: self.context,
                priority: 0,
            },
        };
        Self::request(&self.file, &mut request)?;
        Ok(unsafe { request.state.flags })
    }

    fn request(file: &File, request: &mut Request) -> io::Result<()> {
        if unsafe { ioctl(file.as_raw_fd(), CONTEXT_IOCTL, request as *mut Request) } != 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        let mut request = Request {
            input: Input {
                operation: 2,
                flags: 0,
                context: self.context,
                priority: 0,
            },
        };
        if let Err(error) = Self::request(&self.file, &mut request) {
            eprintln!(
                "vk: AMDGPU reset observer context release failed: {error}; closing its private render fd"
            );
        }
    }
}
