//! Explicit internal access to shared bytes, never CPU visibility admission.
use super::{Fail, HostMap};
use crate::PAGE_SIZE;
use std::sync::atomic::{AtomicU32, Ordering};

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
}
