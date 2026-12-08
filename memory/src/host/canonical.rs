//! Explicit internal access to shared bytes and DMA-BUF host import leases.
use super::HostMap;
use std::any::Any;
use std::os::fd::RawFd;
use std::ptr::NonNull;
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

/// Safe, bounds-checked reader into a pinned `Shared::canonical` guest range.
/// Holds the underlying pin lease so the canonical mapping stays mapped and
/// committed for the lifetime of this view.
#[derive(Clone)]
pub struct CanonicalView {
    base: u64,
    size: u64,
    _pin: Arc<dyn Any + Send + Sync>,
}

impl CanonicalView {
    pub fn canonical_base(&self) -> u64 {
        self.base
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Read a little-endian `u32` directly from `shared.canonical` without locking
    /// `AddressSpace`. Uses an aligned atomic load when 4-byte aligned.
    #[inline]
    pub fn read_u32(&self, offset: u64) -> Option<u32> {
        if offset.checked_add(4)? > self.size {
            return None;
        }
        let ptr = self.base + offset;
        if ptr & 3 == 0 {
            Some(unsafe { AtomicU32::from_ptr(ptr as *mut u32) }.load(Ordering::Acquire))
        } else {
            let mut bytes = [0u8; 4];
            for (i, dst) in bytes.iter_mut().enumerate() {
                *dst = unsafe { AtomicU8::from_ptr((ptr + i as u64) as *mut u8) }
                    .load(Ordering::Acquire);
            }
            Some(u32::from_le_bytes(bytes))
        }
    }

    /// Copy `out.len()` bytes directly from `shared.canonical` at `offset`.
    #[inline]
    pub fn read_bytes(&self, offset: u64, out: &mut [u8]) -> bool {
        let len = out.len() as u64;
        if offset.checked_add(len).is_none_or(|end| end > self.size) {
            return false;
        }
        if out.is_empty() {
            return true;
        }
        let ptr = (self.base + offset) as *const u8;
        unsafe { std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), out.len()) };
        true
    }
}

/// Owned host-import lease for a committed `Shared` (`memfd`) canonical range.
///
/// `slab_owner` retains `Arc<Shared>` so `shared.canonical` cannot unmap until
/// after `vkFreeMemory`. `pool_pin` pins the exact pool range against guest
/// `decommit`/`protect(None)`/`fallocate(PUNCH_HOLE)` without locking `AddressSpace`
/// on drop.
pub struct HostImportLease {
    canonical_base: NonNull<u8>,
    canonical_ptr: NonNull<u8>,
    memfd_len: u64,
    size: u64,
    memfd: RawFd,
    file_offset: u64,
    chunk_epochs: Arc<[AtomicU64]>,
    chunk_live_exports: Arc<[AtomicUsize]>,
    slab_owner: Arc<dyn Any + Send + Sync>,
    pool_pin: Arc<dyn Any + Send + Sync>,
}

unsafe impl Send for HostImportLease {}
unsafe impl Sync for HostImportLease {}

impl HostImportLease {
    pub fn canonical_base(&self) -> NonNull<u8> {
        self.canonical_base
    }

    pub fn canonical_ptr(&self) -> NonNull<u8> {
        self.canonical_ptr
    }

    pub fn memfd_len(&self) -> u64 {
        self.memfd_len
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Raw file descriptor of the `F_SEAL_SHRINK`-sealed `Shared` `memfd`.
    /// Valid for as long as `slab_owner` (or this lease) stays alive.
    pub fn memfd(&self) -> RawFd {
        self.memfd
    }

    /// Page-aligned byte offset into `memfd` corresponding to `canonical_ptr`.
    pub fn file_offset(&self) -> u64 {
        self.file_offset
    }

    /// Per-8 MiB-chunk punch-hole epochs for this `Shared` `memfd`.
    pub fn chunk_epochs(&self) -> Arc<[AtomicU64]> {
        self.chunk_epochs.clone()
    }

    /// Per-8 MiB-chunk live DMA-BUF export counts for this `Shared` `memfd`.
    pub fn chunk_live_exports(&self) -> Arc<[AtomicUsize]> {
        self.chunk_live_exports.clone()
    }

    pub fn view(&self) -> CanonicalView {
        CanonicalView {
            base: self.canonical_ptr.as_ptr() as u64,
            size: self.size,
            _pin: self.pool_pin.clone(),
        }
    }

    pub fn into_owners(
        self,
    ) -> (
        NonNull<u8>,
        NonNull<u8>,
        u64,
        u64,
        Arc<[AtomicU64]>,
        Arc<dyn Any + Send + Sync>,
        Arc<dyn Any + Send + Sync>,
    ) {
        (
            self.canonical_base,
            self.canonical_ptr,
            self.memfd_len,
            self.size,
            self.chunk_epochs,
            self.slab_owner,
            self.pool_pin,
        )
    }
}

impl HostMap {
    /// Acquire a `Shared` (`memfd`) canonical host-import lease for `[addr, addr + len)`.
    ///
    /// Returns `None` when the range is not aligned to `alignment`, not backed by a
    /// `Shared` canonical alias (never imports guest VA), or not fully committed `ST_RW`.
    pub(crate) fn host_import_lease(
        &mut self,
        addr: u64,
        len: u64,
        alignment: u64,
    ) -> Option<HostImportLease> {
        if len == 0
            || !alignment.is_power_of_two()
            || addr & (alignment - 1) != 0
            || len & (alignment - 1) != 0
        {
            return None;
        }
        addr.checked_add(len)?;
        let (index, first, count) = self.find_span(addr, len).ok()?;
        if !self.maps[index].state.allow(first, count, true) {
            return None;
        }
        let shared = self.maps[index].shared.as_ref()?.clone();
        let map_addr = self.maps[index].addr;
        let file_offset = addr - map_addr;
        if file_offset & (alignment - 1) != 0 {
            return None;
        }
        let canonical_base = NonNull::new(shared.address(0) as *mut u8)?;
        let canonical_ptr = NonNull::new(shared.address(file_offset) as *mut u8)?;
        let memfd_len = shared.len();
        let memfd = shared.fd();
        let pool_pin: Arc<dyn Any + Send + Sync> = Arc::new(shared.pin_range(file_offset, len));
        let chunk_epochs = shared.chunk_discard_epochs();
        let chunk_live_exports = shared.chunk_live_exports();
        let slab_owner: Arc<dyn Any + Send + Sync> = shared;
        Some(HostImportLease {
            canonical_base,
            canonical_ptr,
            memfd_len,
            size: len,
            memfd,
            file_offset,
            chunk_epochs,
            chunk_live_exports,
            slab_owner,
            pool_pin,
        })
    }
}
