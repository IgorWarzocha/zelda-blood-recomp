//! A stable device/publication view of watched guest pages.
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::raw::c_int;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

use super::{MAP_NORESERVE, PROT_READ, PROT_WRITE, exclude_from_core, mmap, mmap_failed, munmap};

const MAP_SHARED: c_int = 1;
const MFD_CLOEXEC: u32 = 1;
const MFD_ALLOW_SEALING: u32 = 2;
const F_ADD_SEALS: c_int = 1033;
const F_SEAL_SHRINK: c_int = 2;
// 64 MiB chunks keep the per-submit DMA-BUF global BO list short (~105 BOs vs
// ~320 at 16 MiB); async timeline sparse binding avoids stalling graphics on import.
pub(super) const EXPORT_BYTES: u64 = 64 << 20;
unsafe extern "C" {
    fn memfd_create(name: *const u8, flags: u32) -> c_int;
    fn ftruncate(fd: c_int, length: i64) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn fallocate(fd: c_int, mode: c_int, offset: i64, len: i64) -> c_int;
}

pub(super) struct Shared {
    fd: File,
    canonical: u64,
    len: u64,
    exports: Box<[Mutex<usize>]>,
    pin_count: AtomicUsize,
    next_pin: AtomicU64,
    pins: Mutex<Vec<(u64, u64, u64)>>,
}

/// Independent lock-free-on-fast-path range pin on a [`Shared`] canonical view.
/// Dropping this lease never locks `AddressSpace`, avoiding lock inversions when
/// GPU allocations retire, while keeping `canonical` mapped until `Arc<Shared>` drops.
pub(super) struct SharedPinLease {
    pub(super) shared: Arc<Shared>,
    id: u64,
}

/// Held by the imported memory itself, independently of any one pool pin.
struct Export {
    shared: Arc<Shared>,
    index: usize,
}

impl Drop for Export {
    fn drop(&mut self) {
        *self.shared.exports[self.index].lock().unwrap() -= 1;
    }
}

impl Drop for SharedPinLease {
    fn drop(&mut self) {
        let mut pins = self
            .shared
            .pins
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(pos) = pins.iter().position(|&(id, _, _)| id == self.id) {
            pins.swap_remove(pos);
            self.shared.pin_count.fetch_sub(1, Ordering::Release);
        }
    }
}

impl Shared {
    pub fn new(len: u64) -> io::Result<Arc<Self>> {
        let size = i64::try_from(len).map_err(|_| io::Error::other("memfd length overflow"))?;
        let fd = unsafe {
            memfd_create(
                c"guest-pages".as_ptr().cast(),
                MFD_CLOEXEC | MFD_ALLOW_SEALING,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = unsafe { File::from_raw_fd(fd) };
        if unsafe { ftruncate(fd.as_raw_fd(), size) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // `/dev/udmabuf` requires `F_SEAL_SHRINK` on exported memfds. `F_SEAL_SHRINK`
        // preserves writable `MAP_SHARED` mappings and `fallocate(PUNCH_HOLE | KEEP_SIZE)`.
        if unsafe { fcntl(fd.as_raw_fd(), F_ADD_SEALS, F_SEAL_SHRINK) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let view = unsafe {
            mmap(
                std::ptr::null_mut(),
                len as usize,
                PROT_READ | PROT_WRITE,
                MAP_SHARED | MAP_NORESERVE,
                fd.as_raw_fd(),
                0,
            )
        };
        if view == mmap_failed() {
            return Err(io::Error::last_os_error());
        }
        if let Err(error) = exclude_from_core(view, len as usize) {
            unsafe { munmap(view, len as usize) };
            return Err(error);
        }
        Ok(Arc::new(Self {
            fd,
            canonical: view as u64,
            len,
            exports: (0..len.div_ceil(EXPORT_BYTES))
                .map(|_| Mutex::new(0))
                .collect(),
            pin_count: AtomicUsize::new(0),
            next_pin: AtomicU64::new(1),
            pins: Mutex::new(Vec::new()),
        }))
    }

    pub fn fd(&self) -> c_int {
        self.fd.as_raw_fd()
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub(super) fn export(
        self: &Arc<Self>,
        index: usize,
    ) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        // Serialize only with hole punching, never with a Vulkan call. A live
        // export excludes physical replacement through vkFreeMemory.
        *self.exports.get(index)?.lock().unwrap() += 1;
        Some(Arc::new(Export {
            shared: self.clone(),
            index,
        }))
    }

    pub fn address(&self, offset: u64) -> u64 {
        self.canonical + offset
    }

    pub fn pin_range(self: &Arc<Self>, offset: u64, len: u64) -> SharedPinLease {
        let id = self.next_pin.fetch_add(1, Ordering::Relaxed);
        {
            let mut pins = self.pins.lock().unwrap_or_else(|error| error.into_inner());
            pins.push((id, offset, offset + len));
            self.pin_count.fetch_add(1, Ordering::Release);
        }
        SharedPinLease {
            shared: self.clone(),
            id,
        }
    }

    pub fn pinned_overlap(&self, offset: u64, len: u64) -> bool {
        if len == 0 || self.pin_count.load(Ordering::Acquire) == 0 {
            return false;
        }
        let Some(end) = offset.checked_add(len) else {
            return true;
        };
        let pins = self.pins.lock().unwrap_or_else(|error| error.into_inner());
        pins.iter().any(|&(_, lo, hi)| offset < hi && lo < end)
    }

    /// Shared mappings retain bytes after MADV_DONTNEED. Punching the backing
    /// object preserves anonymous decommit/recommit zeroing for unexported
    /// chunks; chunks with live DMA-BUF exports stay resident and zero in-place
    /// so physical pages pinned by udmabuf are not orphaned and duplicated.
    pub fn discard(&self, offset: u64, len: u64) -> io::Result<()> {
        let end = offset.saturating_add(len).min(self.len);
        let mut lo = offset;
        while lo < end {
            let index = lo / EXPORT_BYTES;
            let hi = ((index + 1) * EXPORT_BYTES).min(end);
            let exports = self.exports[index as usize].lock().unwrap();
            if *exports == 0 {
                if unsafe { fallocate(self.fd(), 3, lo as i64, (hi - lo) as i64) } != 0 {
                    return Err(io::Error::last_os_error());
                }
            } else {
                unsafe {
                    std::ptr::write_bytes(self.address(lo) as *mut u8, 0, (hi - lo) as usize)
                };
            }
            lo = hi;
        }
        Ok(())
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe { munmap(self.canonical as *mut c_void, self.len as usize) };
    }
}
