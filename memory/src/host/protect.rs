use std::ffi::c_void;
use std::os::raw::c_int;

use super::{
    Fail, MADV_DONTNEED, PROT_NONE, PROT_READ, PROT_WRITE, Protect, ST_NONE, ST_READ, ST_RESERVED,
    ST_RW, madvise, mprotect,
};

impl super::HostMap {
    pub fn commit(&mut self, addr: u64, len: u64) -> Result<(), Fail> {
        self.reprotect(addr, len, PROT_READ | PROT_WRITE, ST_RW)
    }

    pub fn decommit(&mut self, addr: u64, len: u64) -> Result<(), Fail> {
        if self.pinned_overlap(addr, len) {
            return Err(Fail { addr, size: len });
        }
        let (index, start, count) = self.find_span(addr, len)?;
        self.fast_regions.remove_region(addr, addr + len);
        let ptr = addr as *mut c_void;
        let bytes = len as usize;
        if let Some(backing) = &self.maps[index].shared {
            backing
                .discard(addr - self.maps[index].addr, len)
                .map_err(|_| Fail { addr, size: len })?;
        }
        let advice = unsafe { madvise(ptr, bytes, MADV_DONTNEED) };
        if advice != 0 || unsafe { mprotect(ptr, bytes, PROT_NONE) } != 0 {
            return Err(Fail { addr, size: len });
        }
        self.maps[index].state.set(start, count, ST_RESERVED);
        Ok(())
    }

    pub fn protect(&mut self, addr: u64, len: u64, protect: Protect) -> Result<(), Fail> {
        let (prot, state) = match protect {
            Protect::None => (PROT_NONE, ST_NONE),
            Protect::Read => (PROT_READ, ST_READ),
            Protect::ReadWrite => (PROT_READ | PROT_WRITE, ST_RW),
        };
        self.reprotect(addr, len, prot, state)
    }

    fn reprotect(&mut self, addr: u64, len: u64, prot: c_int, state: u8) -> Result<(), Fail> {
        if len == 0 {
            return Ok(());
        }
        if state != ST_RW && self.pinned_overlap(addr, len) {
            return Err(Fail { addr, size: len });
        }
        let (index, start, count) = self.find_span(addr, len)?;
        if state != ST_RW {
            self.fast_regions.remove_region(addr, addr + len);
        }
        if unsafe { mprotect(addr as *mut c_void, len as usize, prot) } != 0 {
            return Err(Fail { addr, size: len });
        }
        self.maps[index].state.set(start, count, state);
        self.sync_fast_region_state(index, addr, len, state);
        Ok(())
    }

    pub(crate) fn pinned_overlap(&self, addr: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let Some(end) = addr.checked_add(len) else {
            return true;
        };
        for index in self.overlapping_maps(addr, end) {
            let mapping = &self.maps[index];
            let Some(shared) = &mapping.shared else {
                continue;
            };
            let lo = addr.max(mapping.addr);
            let hi = end.min(mapping.addr + mapping.len);
            if lo < hi && shared.pinned_overlap(lo - mapping.addr, hi - lo) {
                return true;
            }
        }
        false
    }
}
