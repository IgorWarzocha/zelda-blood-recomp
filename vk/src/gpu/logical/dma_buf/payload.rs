//! Fresh host-produced pages, never a live guest or canonical writable alias.
use std::{
    fs::{File, OpenOptions},
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    ptr::NonNull,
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

pub struct SealedStorage {
    fd: OwnedFd,
    bytes: u64,
}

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

    pub fn padded_len(len: u64) -> Option<u64> {
        let page = Self::page_size()?;
        if len == 0 {
            return None;
        }
        len.checked_add(page - 1)
            .map(|size| size / page * page)
            .filter(|&bytes| bytes <= isize::MAX as u64)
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

    pub fn into_parts(self) -> (OwnedFd, u64) {
        (self.fd, self.bytes)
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

    /// Fill the original pages once. The callback sees zero-initialized bytes;
    /// the private writable mapping is gone before the exporter pins them.
    pub fn create<E>(
        self,
        allocation_bytes: u64,
        len: usize,
        io_error: impl Fn(&'static str, io::Error) -> E,
        fill: impl FnOnce(&mut [u8]) -> Result<(), E>,
    ) -> Result<SealedStorage, E> {
        let bytes = SealedStorage::padded_len(allocation_bytes)
            .filter(|&bytes| len != 0 && len as u64 <= bytes)
            .ok_or_else(|| io_error("page_extent", io::Error::from_raw_os_error(libc::EINVAL)))?;
        let raw = unsafe {
            libc::memfd_create(
                c"zelda-readonly-storage".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        let mem = owned(raw).map_err(|error| io_error("memfd_create", error))?;
        let status = unsafe { libc::ftruncate(mem.as_raw_fd(), bytes as libc::off_t) };
        checked(status).map_err(|error| io_error("ftruncate", error))?;
        seal(&mem, libc::F_SEAL_SHRINK | libc::F_SEAL_GROW)
            .map_err(|error| io_error("seal_extent", error))?;
        {
            let mut map =
                FillMap::new(&mem, bytes as usize).map_err(|error| io_error("mmap_fill", error))?;
            fill(map.bytes(len))?;
        }
        let request = Create {
            memfd: mem.as_raw_fd() as u32,
            flags: CLOEXEC,
            offset: 0,
            size: bytes,
        };
        let raw = unsafe { libc::ioctl(self.0.as_raw_fd(), CREATE, &request) };
        let fd = owned(raw).map_err(|error| io_error("udmabuf_create", error))?;
        // Linux refuses write/future-write seals at export time. We retain
        // neither a writable view nor the private memfd after this cut.
        seal(&mem, libc::F_SEAL_FUTURE_WRITE | libc::F_SEAL_SEAL)
            .map_err(|error| io_error("seal_finished_payload", error))?;
        Ok(SealedStorage { fd, bytes })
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

fn seal(fd: &OwnedFd, flags: i32) -> io::Result<()> {
    checked(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, flags) })
}

struct FillMap {
    start: NonNull<u8>,
    size: usize,
}

impl FillMap {
    fn new(fd: &OwnedFd, size: usize) -> io::Result<Self> {
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let Some(start) = NonNull::new(raw.cast()) else {
            unsafe { libc::munmap(raw, size) };
            return Err(io::Error::from_raw_os_error(libc::ENOMEM));
        };
        Ok(Self { start, size })
    }

    fn bytes(&mut self, len: usize) -> &mut [u8] {
        assert!(len <= self.size);
        unsafe { std::slice::from_raw_parts_mut(self.start.as_ptr(), len) }
    }
}

impl Drop for FillMap {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.start.as_ptr().cast(), self.size) };
    }
}
