//! Explicit internal access to shared bytes, never CPU visibility admission.
use super::{Fail, HostMap};
use crate::PAGE_SIZE;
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
    canonical_ptr: NonNull<u8>,
    size: u64,
    slab_ptr: NonNull<u8>,
    slab_size: u64,
    slab_offset: u64,
    memfd: RawFd,
    file_offset: u64,
    slab_file_offset: u64,
    discard_epoch: u64,
    slab_owner: Arc<dyn Any + Send + Sync>,
    pool_pin: Arc<dyn Any + Send + Sync>,
}

unsafe impl Send for HostImportLease {}
unsafe impl Sync for HostImportLease {}

impl HostImportLease {
    pub fn canonical_ptr(&self) -> NonNull<u8> {
        self.canonical_ptr
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn slab_ptr(&self) -> NonNull<u8> {
        self.slab_ptr
    }

    pub fn slab_size(&self) -> u64 {
        self.slab_size
    }

    pub fn slab_offset(&self) -> u64 {
        self.slab_offset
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

    /// Page-aligned byte offset into `memfd` corresponding to `slab_ptr`.
    pub fn slab_file_offset(&self) -> u64 {
        self.slab_file_offset
    }

    /// Monotonic punch-hole epoch on this `Shared` `memfd` when `pool_pin` was acquired.
    pub fn discard_epoch(&self) -> u64 {
        self.discard_epoch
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
        u64,
        NonNull<u8>,
        u64,
        u64,
        Arc<dyn Any + Send + Sync>,
        Arc<dyn Any + Send + Sync>,
    ) {
        (
            self.canonical_ptr,
            self.size,
            self.slab_ptr,
            self.slab_size,
            self.slab_offset,
            self.slab_owner,
            self.pool_pin,
        )
    }
}

impl HostMap {
    /// A CPU store through a shared view is still a CPU mutation, not a GPU
    /// publication. The caller retains the mapping lock and owns admission.
    pub(crate) fn try_shared_cpu_copy(
        &mut self,
        dst: u64,
        src: u64,
        size: usize,
    ) -> Result<bool, Fail> {
        let len = size as u64;
        let Some(source) = self.watched_alias(src, len) else {
            return Ok(false);
        };
        let Some(destination) = self.watched_alias(dst, len) else {
            return Ok(false);
        };
        self.preserve_cpu_generations(dst, len)?;
        self.mark_cpu_dirty(dst, len);
        // Every reservation owns a distinct memfd. Within a reservation the
        // canonical view preserves offsets (and overlap); neither pointer is
        // registered with the guest PTE broker. No Rust references to RAM.
        unsafe { std::ptr::copy(source as *const u8, destination as *mut u8, size) };
        Ok(true)
    }

    pub(crate) fn try_shared_cpu_zero_pair(&mut self, dst: u64) -> Result<bool, Fail> {
        let Some(alias) = self.watched_alias(dst, 16) else {
            return Ok(false);
        };
        if alias & 15 != 0 {
            return Ok(false);
        }
        self.preserve_cpu_generations(dst, 16)?;
        self.mark_cpu_dirty(dst, 16);
        // One aligned STP to the same physical bytes. No Rust guest reference.
        unsafe { (alias as *mut u128).write_volatile(0) };
        Ok(true)
    }

    fn watched_alias(&self, addr: u64, len: u64) -> Option<u64> {
        let (index, _) = self.locate(addr)?;
        let map = &self.maps[index];
        if !map.native || map.watch_failed || addr.checked_add(len)? > map.addr + map.len {
            return None;
        }
        Some(map.shared.as_ref()?.address(addr - map.addr))
    }

    pub(crate) fn canonical_atomic_load_u32(&self, addr: u64) -> Result<u32, Fail> {
        let fail = || Fail { addr, size: 4 };
        if addr & 3 != 0 || !self.is_readable(addr, 4) {
            return Err(fail());
        }
        let pointer = self.canonical_address(addr, 4)?;
        if pointer & 3 != 0 || (pointer == addr && self.guarded(addr, 4)) {
            return Err(fail());
        }
        // The map lock retains the same MAP_SHARED backing as native guest
        // atomics. A guarded guest pointer is never a canonical-view fallback.
        // This observes bytes only, without completion or CPU/PTE admission.
        Ok(unsafe { AtomicU32::from_ptr(pointer as *mut u32) }.load(Ordering::SeqCst))
    }

    pub(crate) fn canonical_address(&self, addr: u64, len: u64) -> Result<u64, Fail> {
        let end = addr.checked_add(len).ok_or(Fail { addr, size: len })?;
        let mapping = self
            .maps
            .iter()
            .find(|map| addr >= map.addr && end <= map.addr + map.len)
            .ok_or(Fail { addr, size: len })?;
        Ok(mapping
            .shared
            .as_ref()
            .map_or(addr, |view| view.address(addr - mapping.addr)))
    }

    pub(crate) fn canonical_read(&self, addr: u64, out: &mut [u8]) -> bool {
        if out.is_empty() {
            return true;
        }
        let len = out.len() as u64;
        if !self.is_readable(addr, len) {
            return false;
        }
        let Ok(pointer) = self.canonical_address(addr, len) else {
            return false;
        };
        Self::read_direct(pointer, out);
        true
    }

    pub(crate) fn canonical_read_append(&self, addr: u64, size: usize, out: &mut Vec<u8>) -> bool {
        if size == 0 {
            return true;
        }
        let len = size as u64;
        if !self.is_readable(addr, len) {
            return false;
        }
        self.canonical_address(addr, len)
            .is_ok_and(|pointer| Self::read_append_direct(pointer, size, out))
    }

    pub(crate) fn canonical_write(&mut self, addr: u64, data: &[u8]) -> Result<(), Fail> {
        if data.is_empty() {
            return Ok(());
        }
        let len = data.len() as u64;
        if !self.is_writable(addr, len) {
            return Err(Fail { addr, size: len });
        }
        let pointer = self.canonical_address(addr, len)?;
        self.preserve_cpu_generations(addr, len)?;
        self.mark_canonical_dirty(addr, len);
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), pointer as *mut u8, data.len()) };
        Ok(())
    }

    pub(crate) fn canonical_write_ranges(
        &mut self,
        addr: u64,
        data: &[u8],
        ranges: &[std::ops::Range<usize>],
    ) -> Result<(), Fail> {
        self.write_ranges_impl(addr, data, ranges, true)
    }

    pub(crate) fn arm_gpu_write(&mut self, addr: u64, len: u64) -> Result<u64, Fail> {
        let fail = || Fail { addr, size: len };
        if !self.is_writable(addr, len) {
            return Err(fail());
        }
        let end = addr
            .checked_add(len)
            .and_then(|n| n.checked_add(PAGE_SIZE - 1))
            .map(|n| n & !(PAGE_SIZE - 1))
            .ok_or_else(fail)?;
        let start = addr & !(PAGE_SIZE - 1);
        let (index, _, _) = self.find_span(start, end - start)?;
        if !self.maps[index].native {
            return Err(fail());
        }
        self.preserve_cpu_generations(start, end - start)?;
        self.harvest(index, start, end - start)?;
        let guard = self.cpu_guard().ok_or_else(fail)?;
        let (generation, newly_revoked) = guard.arm_new_pages(addr, len).map_err(|error| {
            eprintln!("memory: native GPU ownership guard failed: {error}");
            fail()
        })?;
        // Synchronous WP admission records writes before removing protection;
        // its ledger survives PTE eviction. Harvest after the TLB shootdown
        // closes the pre-harvest/revocation gap without inventing CPU stores.
        // Async PTE dirtiness does not survive eviction: invalidate that proof.
        if newly_revoked.is_empty() {
            return Ok(generation);
        }
        self.maps[index].change_cpu_topology();
        let spans = guard.watch_spans(start, end - start).map_err(|_| fail())?;
        for &(lo, hi, sync) in &spans {
            if sync {
                self.harvest(index, lo, hi - lo)?;
            }
        }
        for page in newly_revoked {
            if !spans
                .iter()
                .any(|&(lo, hi, sync)| sync && lo <= page && page < hi)
            {
                let mapping = &mut self.maps[index];
                mapping.cpu_written(((page - mapping.addr) / PAGE_SIZE) as usize);
            }
        }
        Ok(generation)
    }

    /// Acquire a `Shared` (`memfd`) canonical host-import lease for `[addr, addr + len)`.
    ///
    /// Returns `None` when the range is not aligned to `alignment`, not backed by a
    /// `Shared` canonical alias (never imports guest VA), or not fully committed `ST_RW`.
    /// When `slab_size != 0 && len < slab_size` and the range lies within one `slab_size`
    /// window, expands the suggested slab window only across contiguous committed `ST_RW`
    /// pages (never uncommitted sparse `memfd` holes).
    pub(crate) fn host_import_lease(
        &mut self,
        addr: u64,
        len: u64,
        alignment: u64,
        slab_size: u64,
    ) -> Option<HostImportLease> {
        if len == 0
            || !alignment.is_power_of_two()
            || addr & (alignment - 1) != 0
            || len & (alignment - 1) != 0
        {
            return None;
        }
        let end = addr.checked_add(len)?;
        let (index, first, count) = self.find_span(addr, len).ok()?;
        if !self.maps[index].state.allow(first, count, true) {
            return None;
        }
        let shared = self.maps[index].shared.as_ref()?.clone();
        // Coalesce adjacent `HostMap` entries backed by the same `Shared` (`memfd`)
        // with contiguous guest addresses/file offsets so slabs span across split maps.
        let mut lo_idx = index;
        while lo_idx > 0 {
            let prev = &self.maps[lo_idx - 1];
            let cur = &self.maps[lo_idx];
            if prev.addr + prev.len == cur.addr
                && prev
                    .shared
                    .as_ref()
                    .is_some_and(|s| Arc::ptr_eq(s, &shared))
            {
                lo_idx -= 1;
            } else {
                break;
            }
        }
        let mut hi_idx = index;
        while hi_idx + 1 < self.maps.len() {
            let cur = &self.maps[hi_idx];
            let next = &self.maps[hi_idx + 1];
            if cur.addr + cur.len == next.addr
                && next
                    .shared
                    .as_ref()
                    .is_some_and(|s| Arc::ptr_eq(s, &shared))
            {
                hi_idx += 1;
            } else {
                break;
            }
        }
        let run_addr = self.maps[lo_idx].addr;
        let run_end = self.maps[hi_idx].addr + self.maps[hi_idx].len;
        let (slab_addr, slab_end) = if slab_size != 0
            && slab_size.is_power_of_two()
            && slab_size >= alignment
            && len < slab_size
        {
            let win_lo = addr & !(slab_size - 1);
            let win_hi = end.checked_next_multiple_of(slab_size);
            let (bound_lo, bound_hi) = if win_hi == win_lo.checked_add(slab_size) {
                (
                    win_lo.max(run_addr),
                    win_lo.saturating_add(slab_size).min(run_end),
                )
            } else {
                // Pool straddles a `slab_size` alignment boundary: center a sliding
                // `slab_size` arena around `[addr, end)` instead of emitting a tiny BO.
                let pad = (slab_size - len) / 2;
                let lo = addr.saturating_sub(pad).max(run_addr) & !(alignment - 1);
                let hi = lo.saturating_add(slab_size).min(run_end).max(end);
                (lo.min(addr), hi)
            };
            // Expand strictly across contiguous committed ST_RW pages across the
            // coalesced `Shared` run (never pinning uncommitted sparse memfd holes).
            let mut s_lo = expand_down_rw(&self.maps, lo_idx, hi_idx, addr, bound_lo);
            let mut s_hi = expand_up_rw(&self.maps, lo_idx, hi_idx, end, bound_hi);
            // If an aligned slab boundary stopped expansion early while contiguous
            // committed ST_RW pages continue across it, spill up to `slab_size`.
            if s_hi - s_lo < slab_size && s_hi == bound_hi && s_hi < run_end {
                let spill_hi = s_lo.saturating_add(slab_size).min(run_end);
                s_hi = expand_up_rw(&self.maps, lo_idx, hi_idx, s_hi, spill_hi);
            }
            if s_hi - s_lo < slab_size && s_lo == bound_lo && s_lo > run_addr {
                let spill_lo = s_hi.saturating_sub(slab_size).max(run_addr);
                s_lo = expand_down_rw(&self.maps, lo_idx, hi_idx, s_lo, spill_lo);
            }
            if alignment > PAGE_SIZE {
                s_lo = s_lo.checked_next_multiple_of(alignment)?.min(addr);
                s_hi = (s_hi & !(alignment - 1)).max(end);
            }
            (s_lo, s_hi)
        } else {
            (addr, end)
        };
        let file_offset = addr - run_addr;
        let slab_file_offset = slab_addr - run_addr;
        let slab_len = slab_end - slab_addr;
        if file_offset & (alignment - 1) != 0
            || slab_file_offset & (alignment - 1) != 0
            || slab_len & (alignment - 1) != 0
        {
            return None;
        }
        let _ = self.preserve_cpu_generations(addr, len);
        self.invalidate_source_receipts_for(addr, end, "host-import-lease");
        let canonical_ptr = NonNull::new(shared.address(file_offset) as *mut u8)?;
        let slab_ptr = NonNull::new(shared.address(slab_file_offset) as *mut u8)?;
        let memfd = shared.fd();
        let pool_pin: Arc<dyn Any + Send + Sync> = Arc::new(shared.pin_range(file_offset, len));
        let discard_epoch = shared.discard_epoch();
        let slab_owner: Arc<dyn Any + Send + Sync> = shared;
        Some(HostImportLease {
            canonical_ptr,
            size: len,
            slab_ptr,
            slab_size: slab_len,
            slab_offset: addr - slab_addr,
            memfd,
            file_offset,
            slab_file_offset,
            discard_epoch,
            slab_owner,
            pool_pin,
        })
    }
}

fn expand_down_rw(
    maps: &[super::Mapping],
    lo_idx: usize,
    hi_idx: usize,
    mut cur_addr: u64,
    limit: u64,
) -> u64 {
    let mut map_idx = hi_idx;
    while map_idx > lo_idx && maps[map_idx].addr >= cur_addr {
        map_idx -= 1;
    }
    while cur_addr > limit {
        let m = &maps[map_idx];
        let mut lo_page = ((cur_addr - m.addr) / PAGE_SIZE) as usize;
        let target_addr = limit.max(m.addr);
        let min_page = ((target_addr - m.addr) / PAGE_SIZE) as usize;
        for &stride in &[2048usize, 256, 32, 1] {
            while lo_page >= min_page + stride {
                if m.state.allow(lo_page - stride, stride, true) {
                    lo_page -= stride;
                } else {
                    break;
                }
            }
        }
        cur_addr = m.addr + (lo_page as u64) * PAGE_SIZE;
        if lo_page > min_page || map_idx == lo_idx {
            break;
        }
        map_idx -= 1;
    }
    cur_addr
}

fn expand_up_rw(
    maps: &[super::Mapping],
    lo_idx: usize,
    hi_idx: usize,
    mut cur_addr: u64,
    limit: u64,
) -> u64 {
    let mut map_idx = lo_idx;
    while map_idx < hi_idx && maps[map_idx].addr + maps[map_idx].len <= cur_addr {
        map_idx += 1;
    }
    while cur_addr < limit {
        let m = &maps[map_idx];
        let mut hi_page = ((cur_addr - m.addr) / PAGE_SIZE) as usize;
        let target_addr = limit.min(m.addr + m.len);
        let max_page = ((target_addr - m.addr) / PAGE_SIZE) as usize;
        for &stride in &[2048usize, 256, 32, 1] {
            while hi_page + stride <= max_page {
                if m.state.allow(hi_page, stride, true) {
                    hi_page += stride;
                } else {
                    break;
                }
            }
        }
        cur_addr = m.addr + (hi_page as u64) * PAGE_SIZE;
        if hi_page < max_page || map_idx == hi_idx {
            break;
        }
        map_idx += 1;
    }
    cur_addr
}
