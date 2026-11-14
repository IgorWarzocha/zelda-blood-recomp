use std::ffi::c_void;
use std::os::raw::c_int;

use super::{
    Fail, HostState, MADV_DONTNEED, PROT_NONE, PROT_READ, PROT_WRITE, Protect, ST_NONE, ST_READ,
    ST_RESERVED, ST_RW, madvise, mprotect,
};
use crate::PAGE_SIZE;

impl super::HostMap {
    pub fn commit(&mut self, addr: u64, len: u64) -> Result<(), Fail> {
        self.reprotect(addr, len, PROT_READ | PROT_WRITE, ST_RW)
    }

    pub fn decommit(&mut self, addr: u64, len: u64) -> Result<(), Fail> {
        if self.guarded(addr, len) {
            return Err(Fail { addr, size: len });
        }
        if self.pinned_overlap(addr, len) {
            return Err(Fail { addr, size: len });
        }
        let (index, start, count) = self.find_span(addr, len)?;
        self.preserve_cpu_generations(addr, len)?;
        self.maps[index].change_cpu_topology();
        self.harvest(index, addr, len)?;
        // MADV_DONTNEED can discard bytes even if the following mprotect
        // fails. Invalidate observations before that first destructive call.
        for page in start..start + count {
            self.maps[index].cpu_written(page);
        }
        let ptr = addr as *mut c_void;
        let bytes = len as usize;
        if let Some(backing) = &self.maps[index].shared {
            backing
                .discard(addr - self.maps[index].addr, len)
                .map_err(|_| Fail { addr, size: len })?;
        }
        // `madvise` then `mprotect`, and skip the protect when the advice fails.
        let advice = unsafe { madvise(ptr, bytes, MADV_DONTNEED) };
        if advice != 0 || unsafe { mprotect(ptr, bytes, PROT_NONE) } != 0 {
            return Err(Fail { addr, size: len });
        }
        let mapping = &mut self.maps[index];
        for state in &mut mapping.state[start..start + count] {
            *state = ST_RESERVED;
        }
        if mapping.watch {
            for page in start..start + count {
                mapping.dirty[page / 64] &= !(1u64 << (page % 64));
            }
        }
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

    /// The run of pages in the same state starting at `addr`, ending at or before `limit`.
    pub fn run(&self, addr: u64, limit: u64) -> (HostState, u64) {
        if addr >= limit {
            return (HostState::Free, limit);
        }
        let Some((index, page)) = self.locate(addr) else {
            let mut end = limit;
            for mapping in &self.maps {
                if mapping.addr > addr && mapping.addr < end {
                    end = mapping.addr;
                }
            }
            return (HostState::Free, end);
        };
        let mapping = &self.maps[index];
        let state = mapping.state[page];
        let mut next = page + 1;
        while next < mapping.state.len() {
            let page_addr = mapping.addr + next as u64 * PAGE_SIZE;
            if page_addr >= limit || mapping.state[next] != state {
                break;
            }
            next += 1;
        }
        let end = (mapping.addr + next as u64 * PAGE_SIZE).min(limit);
        (decode(state), end)
    }

    fn reprotect(&mut self, addr: u64, len: u64, prot: c_int, state: u8) -> Result<(), Fail> {
        if len == 0 {
            return Ok(());
        }
        if self.guarded(addr, len) {
            return Err(Fail { addr, size: len });
        }
        if state != ST_RW && self.pinned_overlap(addr, len) {
            return Err(Fail { addr, size: len });
        }
        let (index, start, count) = self.find_span(addr, len)?;
        self.maps[index].change_cpu_topology();
        self.harvest(index, addr, len)?;
        if unsafe { mprotect(addr as *mut c_void, len as usize, prot) } != 0 {
            return Err(Fail { addr, size: len });
        }
        for slot in &mut self.maps[index].state[start..start + count] {
            *slot = state;
        }
        // Permission/remap changes invalidate old observations, even if the
        // bytes happen to be unchanged. Account stores before re-arming so a
        // native store racing this transition cannot resurrect an old stamp.
        self.mark_cpu_dirty(addr, len);
        if self.maps[index].native {
            self.native_watch
                .as_ref()
                .expect("registered native write watch")
                .arm(addr, len)
                .map_err(|error| {
                    self.maps[index].watch_failed = true;
                    eprintln!("memory: write watch re-arm {addr:#x}+{len:#x} failed: {error}");
                    Fail { addr, size: len }
                })?;
        }
        Ok(())
    }
}

fn decode(state: u8) -> HostState {
    match state {
        ST_RESERVED => HostState::Reserved,
        ST_NONE => HostState::Committed(Protect::None),
        ST_READ => HostState::Committed(Protect::Read),
        _ => HostState::Committed(Protect::ReadWrite),
    }
}
