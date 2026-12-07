//! Linux `/dev/udmabuf` exporter for `F_SEAL_SHRINK`-sealed `memfd` slices.
use std::{
    fs::{File, OpenOptions},
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    sync::OnceLock,
};

#[repr(C)]
struct Create {
    memfd: u32,
    flags: u32,
    offset: u64,
    size: u64,
}

// Linux asm-generic _IOW('u', 0x42, struct udmabuf_create) on the host ABI.
const CREATE: libc::c_ulong = (1 << 30)
    | ((size_of::<Create>() as libc::c_ulong) << 16)
    | ((b'u' as libc::c_ulong) << 8)
    | 0x42;
const CLOEXEC: u32 = 1;

pub struct SealedStorage;

/// The one process-owned exporter, admitted before creating a Vulkan object.
pub struct StorageExporter(&'static File);

impl SealedStorage {
    pub fn page_size() -> Option<u64> {
        static PAGE: OnceLock<Option<u64>> = OnceLock::new();
        *PAGE.get_or_init(|| {
            let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
            (page > 0)
                .then_some(page as u64)
                .filter(|p| p.is_power_of_two())
        })
    }

    pub fn exporter() -> io::Result<StorageExporter> {
        static EXPORTER: OnceLock<Result<File, i32>> = OnceLock::new();
        let exporter = EXPORTER
            .get_or_init(|| {
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("/dev/udmabuf")
                    .map_err(|error| error.raw_os_error().unwrap_or(libc::EIO))
            })
            .as_ref()
            .map_err(|&os| io::Error::from_raw_os_error(os))?;
        Ok(StorageExporter(exporter))
    }
}

impl StorageExporter {
    /// Export an existing `F_SEAL_SHRINK`-sealed `memfd` slice `[offset, offset + size)`
    /// as a Linux `dma_buf` fd via `/dev/udmabuf` (`UDMABUF_CREATE`).
    /// Both `offset` and `size` must be host-page-aligned and `size > 0`.
    pub fn export_memfd_slice(self, memfd: RawFd, offset: u64, size: u64) -> io::Result<OwnedFd> {
        let memfd = u32::try_from(memfd).map_err(|_| io::Error::from_raw_os_error(libc::EBADF))?;
        if size == 0 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let request = Create {
            memfd,
            flags: CLOEXEC,
            offset,
            size,
        };
        let raw = unsafe { libc::ioctl(self.0.as_raw_fd(), CREATE, &request) };
        owned(raw)
    }
}

fn checked(result: i32) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn owned(result: i32) -> io::Result<OwnedFd> {
    checked(result)?;
    Ok(unsafe { OwnedFd::from_raw_fd(result) })
}
