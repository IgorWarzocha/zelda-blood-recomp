//! Explicit internal access to shared bytes and DMA-BUF host import leases.
use super::{
    HostMap,
    shared::{EXPORT_BYTES, SharedPinLease},
};
use std::any::Any;
use std::os::fd::RawFd;
use std::ptr::NonNull;
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicU32, Ordering},
};

/// Safe, bounds-checked reader into a pinned `Shared::canonical` guest range.
/// Holds the underlying pin lease so the canonical mapping stays mapped and
/// committed for the lifetime of this view.
#[derive(Clone)]
pub struct CanonicalView {
    base: u64,
    size: u64,
    _pin: Arc<SharedPinLease>,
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

/// Exact pool pin. Shared DMA-BUF exports retain the backing independently
/// so sharing an export never pins another pool's guest range.
pub struct HostImportLease {
    pin: Arc<SharedPinLease>,
    file_offset: u64,
    size: u64,
}

impl HostImportLease {
    pub const CHUNK_SIZE: u64 = EXPORT_BYTES;

    pub fn canonical_base(&self) -> NonNull<u8> {
        NonNull::new(self.pin.shared.address(0) as *mut u8).unwrap()
    }

    pub fn canonical_ptr(&self) -> NonNull<u8> {
        NonNull::new(self.pin.shared.address(self.file_offset) as *mut u8).unwrap()
    }

    pub fn memfd_len(&self) -> u64 {
        self.pin.shared.len()
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn memfd(&self) -> RawFd {
        self.pin.shared.fd()
    }

    pub fn file_offset(&self) -> u64 {
        self.file_offset
    }

    /// Acquire before exporting a chunk and retain through physical release.
    pub fn export_chunk(&self, index: u64) -> Option<Arc<dyn Any + Send + Sync>> {
        self.pin.shared.export(usize::try_from(index).ok()?)
    }

    pub fn view(&self) -> CanonicalView {
        CanonicalView {
            base: self.pin.shared.address(self.file_offset),
            size: self.size,
            _pin: self.pin.clone(),
        }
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
        NonNull::new(shared.address(0) as *mut u8)?;
        NonNull::new(shared.address(file_offset) as *mut u8)?;
        Some(HostImportLease {
            pin: Arc::new(shared.pin_range(file_offset, len)),
            file_offset,
            size: len,
        })
    }
}
