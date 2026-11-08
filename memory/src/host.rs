//! Linux mappings for the identity guest address space.
//!
//! Reservations follow `plat_mem_reserve` in `runtime/platform/linux.c`:
//! `MAP_FIXED_NOREPLACE` anonymous pages, commit via `mprotect`, decommit via
//! `MADV_DONTNEED`. Guest addresses are the host addresses passed to those calls.
//!
//! Flag values are the Linux ABI. libc supplies the symbols; libstd already
//! links it.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::os::raw::{c_int, c_ulong};

use crate::PAGE_SIZE;

const PROT_NONE: c_int = 0;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_PRIVATE: c_int = 0x02;
const MAP_ANONYMOUS: c_int = 0x20;
const MAP_NORESERVE: c_int = 0x4000;
const MAP_FIXED_NOREPLACE: c_int = 0x100000;
const MADV_DONTNEED: c_int = 4;
const MADV_NOHUGEPAGE: c_int = 15;

const ST_RESERVED: u8 = 0;
const ST_NONE: u8 = 1;
const ST_READ: u8 = 2;
const ST_RW: u8 = 3;

#[allow(unknown_lints, missing_unsafe_on_extern)]
extern "C" {
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
    fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    fn madvise(addr: *mut c_void, len: usize, advice: c_int) -> c_int;
    fn process_vm_readv(
        pid: c_int,
        local_iov: *const IoVec,
        liovcnt: c_ulong,
        remote_iov: *const IoVec,
        riovcnt: c_ulong,
        flags: c_ulong,
    ) -> isize;
}

#[repr(C)]
struct IoVec {
    iov_base: *mut c_void,
    iov_len: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protect {
    None,
    Read,
    ReadWrite,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostState {
    Free,
    Reserved,
    Committed(Protect),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fail {
    pub addr: u64,
    pub size: u64,
}

struct Mapping {
    addr: u64,
    len: u64,
    watch: bool,
    state: Vec<u8>,
    dirty: Vec<u64>,
}

/// Reservations owned by one address space. Drop releases them.
#[derive(Default)]
pub struct HostMap {
    maps: Vec<Mapping>,
}

impl Drop for HostMap {
    fn drop(&mut self) {
        for mapping in &self.maps {
            unsafe {
                munmap(mapping.addr as *mut c_void, mapping.len as usize);
            }
        }
    }
}

impl HostMap {
    /// Reserve `[addr, addr + len)` inaccessible, exactly there.
    ///
    /// Fails when any of the range is taken. `watch` asks the kernel not to
    /// promote the reservation to huge pages, matching the write-watch reservations.
    pub fn reserve(&mut self, addr: u64, len: u64, watch: bool) -> Result<(), Fail> {
        if !page_range(addr, len) {
            return Err(Fail { addr, size: len });
        }
        let flags = MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED_NOREPLACE;
        let requested = addr as *mut c_void;
        let mapped = unsafe { mmap(requested, len as usize, PROT_NONE, flags, -1, 0) };
        if mapped != requested {
            if !mapped.is_null() && mapped != mmap_failed() {
                unsafe { munmap(mapped, len as usize) };
            }
            return Err(Fail { addr, size: len });
        }
        if watch {
            unsafe { madvise(mapped, len as usize, MADV_NOHUGEPAGE) };
        }
        let pages = (len / PAGE_SIZE) as usize;
        let dirty_words = if watch { pages.div_ceil(64) } else { 0 };
        self.maps.push(Mapping {
            addr,
            len,
            watch,
            state: vec![ST_RESERVED; pages],
            dirty: vec![0; dirty_words],
        });
        Ok(())
    }

    pub fn commit(&mut self, addr: u64, len: u64) -> Result<(), Fail> {
        self.reprotect(addr, len, PROT_READ | PROT_WRITE, ST_RW)
    }

    pub fn decommit(&mut self, addr: u64, len: u64) -> Result<(), Fail> {
        let (index, start, count) = self.find_span(addr, len)?;
        let ptr = addr as *mut c_void;
        let bytes = len as usize;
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

    /// `plat_mem_read`: copy `out.len()` bytes, or fail without faulting.
    pub fn read(addr: u64, out: &mut [u8]) -> bool {
        if out.is_empty() {
            return true;
        }
        let local = IoVec {
            iov_base: out.as_mut_ptr().cast(),
            iov_len: out.len(),
        };
        let remote = IoVec {
            iov_base: addr as *mut c_void,
            iov_len: out.len(),
        };
        let copied =
            unsafe { process_vm_readv(std::process::id() as c_int, &local, 1, &remote, 1, 0) };
        copied == out.len() as isize
    }

    /// Store `data` at `addr` when every touched page is committed read-write.
    ///
    /// The copy is the host store used by `ST*` and by `memcpy` in `mem_map`.
    /// A range that would fault returns [`Fail`] and is left untouched.
    pub fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), Fail> {
        if data.is_empty() {
            return Ok(());
        }
        let len = data.len() as u64;
        if !self.is_writable(addr, len) {
            return Err(Fail { addr, size: len });
        }
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), addr as *mut u8, data.len());
        }
        self.mark_dirty(addr, len);
        Ok(())
    }

    /// `memcpy` from `src` to `dst`. Both ranges must already be mapped.
    ///
    /// `dst` is committed read-write. `src` is readable. The ranges do not overlap:
    /// stack destinations and heap or alias sources are different regions.
    pub fn copy(&mut self, dst: u64, src: u64, len: u64) -> Result<(), Fail> {
        if len == 0 {
            return Ok(());
        }
        if overlaps(dst, len, src, len)
            || !self.is_writable(dst, len)
            || !self.is_readable(src, len)
        {
            return Err(Fail {
                addr: dst,
                size: len,
            });
        }
        unsafe {
            std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, len as usize);
        }
        self.mark_dirty(dst, len);
        Ok(())
    }

    pub fn zero(&mut self, addr: u64, len: u64) -> Result<(), Fail> {
        if len == 0 {
            return Ok(());
        }
        if !self.is_writable(addr, len) {
            return Err(Fail { addr, size: len });
        }
        unsafe {
            std::ptr::write_bytes(addr as *mut u8, 0, len as usize);
        }
        self.mark_dirty(addr, len);
        Ok(())
    }

    /// Page addresses inside `[addr, addr + len)` with the dirty bit set.
    ///
    /// `None` when that span is not one watched reservation. A page past `max`
    /// stays dirty.
    pub fn written(&mut self, addr: u64, len: u64, max: usize, reset: bool) -> Option<Vec<u64>> {
        if len == 0 {
            return Some(Vec::new());
        }
        let end = addr.checked_add(len)?;
        let index = self.maps.iter().position(|mapping| {
            mapping.watch && addr >= mapping.addr && end <= mapping.addr + mapping.len
        })?;
        let base = self.maps[index].addr;
        let first = ((addr - base) / PAGE_SIZE) as usize;
        let last = ((end - 1 - base) / PAGE_SIZE) as usize;
        let mut pages = Vec::new();
        for page in first..=last {
            let dirty = {
                let mapping = &self.maps[index];
                let bit = 1u64 << (page % 64);
                mapping.dirty[page / 64] & bit != 0
            };
            if !dirty {
                continue;
            }
            if pages.len() == max {
                break;
            }
            pages.push(base + page as u64 * PAGE_SIZE);
            if reset {
                let mapping = &mut self.maps[index];
                mapping.dirty[page / 64] &= !(1u64 << (page % 64));
            }
        }
        Some(pages)
    }

    fn reprotect(&mut self, addr: u64, len: u64, prot: c_int, state: u8) -> Result<(), Fail> {
        if len == 0 {
            return Ok(());
        }
        let (index, start, count) = self.find_span(addr, len)?;
        if unsafe { mprotect(addr as *mut c_void, len as usize, prot) } != 0 {
            return Err(Fail { addr, size: len });
        }
        for slot in &mut self.maps[index].state[start..start + count] {
            *slot = state;
        }
        Ok(())
    }

    fn find_span(&self, addr: u64, len: u64) -> Result<(usize, usize, usize), Fail> {
        if !page_range(addr, len) {
            return Err(Fail { addr, size: len });
        }
        let Some(end) = addr.checked_add(len) else {
            return Err(Fail { addr, size: len });
        };
        for (index, mapping) in self.maps.iter().enumerate() {
            let Some(mapping_end) = mapping.addr.checked_add(mapping.len) else {
                continue;
            };
            if addr >= mapping.addr && end <= mapping_end {
                let start = ((addr - mapping.addr) / PAGE_SIZE) as usize;
                let count = (len / PAGE_SIZE) as usize;
                return Ok((index, start, count));
            }
        }
        Err(Fail { addr, size: len })
    }

    fn locate(&self, addr: u64) -> Option<(usize, usize)> {
        for (index, mapping) in self.maps.iter().enumerate() {
            if addr >= mapping.addr && addr < mapping.addr + mapping.len {
                return Some((index, ((addr - mapping.addr) / PAGE_SIZE) as usize));
            }
        }
        None
    }

    fn is_writable(&self, addr: u64, len: u64) -> bool {
        self.pages_are(addr, len, true)
    }

    fn is_readable(&self, addr: u64, len: u64) -> bool {
        self.pages_are(addr, len, false)
    }

    fn pages_are(&self, addr: u64, len: u64, write: bool) -> bool {
        let Some(last) = addr.checked_add(len - 1) else {
            return false;
        };
        let mut page = addr & !(PAGE_SIZE - 1);
        let end_page = last & !(PAGE_SIZE - 1);
        loop {
            let Some((index, slot)) = self.locate(page) else {
                return false;
            };
            let state = self.maps[index].state[slot];
            let ok = if write {
                state == ST_RW
            } else {
                state == ST_READ || state == ST_RW
            };
            if !ok {
                return false;
            }
            if page == end_page {
                return true;
            }
            page += PAGE_SIZE;
        }
    }

    fn mark_dirty(&mut self, addr: u64, len: u64) {
        let Some(last) = addr.checked_add(len - 1) else {
            return;
        };
        let mut page = addr & !(PAGE_SIZE - 1);
        let end_page = last & !(PAGE_SIZE - 1);
        loop {
            if let Some((index, slot)) = self.locate(page) {
                let mapping = &mut self.maps[index];
                if mapping.watch {
                    mapping.dirty[slot / 64] |= 1u64 << (slot % 64);
                }
            }
            if page == end_page {
                break;
            }
            page += PAGE_SIZE;
        }
    }
}

fn page_range(addr: u64, len: u64) -> bool {
    len != 0 && addr % PAGE_SIZE == 0 && len % PAGE_SIZE == 0
}

fn mmap_failed() -> *mut c_void {
    usize::MAX as *mut c_void
}

fn decode(state: u8) -> HostState {
    match state {
        ST_RESERVED => HostState::Reserved,
        ST_NONE => HostState::Committed(Protect::None),
        ST_READ => HostState::Committed(Protect::Read),
        _ => HostState::Committed(Protect::ReadWrite),
    }
}

fn overlaps(a: u64, n: u64, b: u64, m: u64) -> bool {
    a < b.wrapping_add(m) && b < a.wrapping_add(n)
}

#[inline]
pub unsafe fn load_u8(addr: u64) -> u8 {
    std::ptr::read_unaligned(addr as *const u8)
}

#[inline]
pub unsafe fn load_u16(addr: u64) -> u16 {
    std::ptr::read_unaligned(addr as *const u16)
}

#[inline]
pub unsafe fn load_u32(addr: u64) -> u32 {
    std::ptr::read_unaligned(addr as *const u32)
}

#[inline]
pub unsafe fn load_u64(addr: u64) -> u64 {
    std::ptr::read_unaligned(addr as *const u64)
}

#[inline]
pub unsafe fn store_u8(addr: u64, value: u8) {
    std::ptr::write_unaligned(addr as *mut u8, value);
}

#[inline]
pub unsafe fn store_u16(addr: u64, value: u16) {
    std::ptr::write_unaligned(addr as *mut u16, value);
}

#[inline]
pub unsafe fn store_u32(addr: u64, value: u32) {
    std::ptr::write_unaligned(addr as *mut u32, value);
}

#[inline]
pub unsafe fn store_u64(addr: u64, value: u64) {
    std::ptr::write_unaligned(addr as *mut u64, value);
}
