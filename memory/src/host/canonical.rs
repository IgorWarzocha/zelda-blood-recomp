//! Explicit internal access to shared bytes, never CPU visibility admission.
use super::{Fail, HostMap};
use crate::PAGE_SIZE;

impl HostMap {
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
        self.canonical_address(addr, len)
            .is_ok_and(|pointer| Self::read(pointer, out))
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
        // Require one owned contiguous backing before any masked stores.
        self.canonical_address(addr, data.len() as u64)?;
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
