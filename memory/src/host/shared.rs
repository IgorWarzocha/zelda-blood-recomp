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
unsafe extern "C" {
    fn memfd_create(name: *const u8, flags: u32) -> c_int;
    fn ftruncate(fd: c_int, length: i64) -> c_int;
    fn fallocate(fd: c_int, mode: c_int, offset: i64, len: i64) -> c_int;
}

pub(super) struct Shared {
    fd: File,
    canonical: u64,
    len: u64,
    pin_count: AtomicUsize,
    next_pin: AtomicU64,
    pins: Mutex<Vec<(u64, u64, u64)>>,
}

/// Independent lock-free-on-fast-path range pin on a [`Shared`] canonical view.
/// Dropping this lease never locks `AddressSpace`, avoiding lock inversions when
/// GPU allocations retire, while keeping `canonical` mapped until `Arc<Shared>` drops.
pub(super) struct SharedPinLease {
    shared: Arc<Shared>,
    id: u64,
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
        let fd = unsafe { memfd_create(c"guest-pages".as_ptr().cast(), 1) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = unsafe { File::from_raw_fd(fd) };
        if unsafe { ftruncate(fd.as_raw_fd(), size) } != 0 {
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
            pin_count: AtomicUsize::new(0),
            next_pin: AtomicU64::new(1),
            pins: Mutex::new(Vec::new()),
        }))
    }

    pub fn fd(&self) -> c_int {
        self.fd.as_raw_fd()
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
    /// object is required to preserve anonymous decommit/recommit zeroing.
    pub fn discard(&self, offset: u64, len: u64) -> io::Result<()> {
        if unsafe { fallocate(self.fd(), 3, offset as i64, len as i64) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe { munmap(self.canonical as *mut c_void, self.len as usize) };
    }
}
