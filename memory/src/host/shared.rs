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
const DISCARD_CHUNK_SIZE: u64 = 8 << 20;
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
    chunk_discard_epochs: Arc<[AtomicU64]>,
    chunk_live_exports: Arc<[AtomicUsize]>,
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
        let chunks = len.div_ceil(DISCARD_CHUNK_SIZE) as usize;
        let chunk_discard_epochs: Arc<[AtomicU64]> = (0..chunks)
            .map(|_| AtomicU64::new(0))
            .collect::<Vec<_>>()
            .into();
        let chunk_live_exports: Arc<[AtomicUsize]> = (0..chunks)
            .map(|_| AtomicUsize::new(0))
            .collect::<Vec<_>>()
            .into();
        Ok(Arc::new(Self {
            fd,
            canonical: view as u64,
            len,
            chunk_discard_epochs,
            chunk_live_exports,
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

    pub fn chunk_discard_epochs(&self) -> Arc<[AtomicU64]> {
        self.chunk_discard_epochs.clone()
    }

    pub fn chunk_live_exports(&self) -> Arc<[AtomicUsize]> {
        self.chunk_live_exports.clone()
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
        if len == 0 {
            return Ok(());
        }
        if self.chunk_discard_epochs.is_empty() {
            if unsafe { fallocate(self.fd(), 3, offset as i64, len as i64) } != 0 {
                return Err(io::Error::last_os_error());
            }
            return Ok(());
        }
        struct OddEpochGuard<'a>(&'a AtomicU64);
        impl Drop for OddEpochGuard<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Release);
            }
        }
        let end = offset.saturating_add(len).min(self.len);
        if end <= offset {
            return Ok(());
        }
        let max_idx = self.chunk_discard_epochs.len() - 1;
        let first = ((offset / DISCARD_CHUNK_SIZE) as usize).min(max_idx);
        let last = (((end - 1) / DISCARD_CHUNK_SIZE) as usize).min(max_idx);
        for chunk_idx in first..=last {
            let chunk_lo = (chunk_idx as u64) * DISCARD_CHUNK_SIZE;
            let chunk_hi = chunk_lo + DISCARD_CHUNK_SIZE;
            let seg_lo = chunk_lo.max(offset);
            let seg_hi = chunk_hi.min(end);
            if seg_hi <= seg_lo {
                continue;
            }
            let seg_len = seg_hi - seg_lo;
            if self.chunk_live_exports[chunk_idx].load(Ordering::Acquire) != 0 {
                unsafe {
                    std::ptr::write_bytes(
                        (self.canonical + seg_lo) as *mut u8,
                        0,
                        seg_len as usize,
                    );
                }
                continue;
            }
            let epoch_slot = &self.chunk_discard_epochs[chunk_idx];
            loop {
                let epoch = epoch_slot.load(Ordering::Acquire);
                if epoch & 1 != 0 {
                    std::hint::spin_loop();
                    continue;
                }
                if epoch_slot
                    .compare_exchange_weak(epoch, epoch + 1, Ordering::SeqCst, Ordering::Acquire)
                    .is_ok()
                {
                    break;
                }
            }
            let _guard = OddEpochGuard(epoch_slot);
            if self.chunk_live_exports[chunk_idx].load(Ordering::SeqCst) != 0 {
                unsafe {
                    std::ptr::write_bytes(
                        (self.canonical + seg_lo) as *mut u8,
                        0,
                        seg_len as usize,
                    );
                }
                continue;
            }
            if unsafe { fallocate(self.fd(), 3, seg_lo as i64, seg_len as i64) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe { munmap(self.canonical as *mut c_void, self.len as usize) };
    }
}
