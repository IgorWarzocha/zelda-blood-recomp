//! Linux mappings for the identity guest address space.
//!
//! Fixed identity reservations use `mprotect` for guest permissions. Shared
//! reservations use `memfd` backing so GPU imports stay zero-copy.

#![allow(unsafe_code)]

mod bytes;
mod canonical;
mod cpu_io;
mod fast_regions;
mod page_states;
mod protect;
mod shared;

pub(crate) use bytes::{
    load_u8, load_u16, load_u32, load_u64, store_u8, store_u16, store_u32, store_u64,
};
pub use canonical::{CanonicalView, HostImportLease};
pub use fast_regions::FastRegions;

use std::ffi::c_void;
use std::os::raw::c_int;

use crate::PAGE_SIZE;

const PROT_NONE: c_int = 0;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_SHARED: c_int = 0x01;
const MAP_PRIVATE: c_int = 0x02;
const MAP_ANONYMOUS: c_int = 0x20;
const MAP_NORESERVE: c_int = 0x4000;
const MAP_FIXED_NOREPLACE: c_int = 0x100000;
const MADV_DONTNEED: c_int = 4;
const MADV_NOHUGEPAGE: c_int = 15;
const MADV_DONTDUMP: c_int = 16;

const ST_RESERVED: u8 = 0;
const ST_NONE: u8 = 1;
const ST_READ: u8 = 2;
const ST_RW: u8 = 3;

#[allow(unknown_lints, missing_unsafe_on_extern)]
unsafe extern "C" {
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
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protect {
    None,
    Read,
    ReadWrite,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fail {
    pub addr: u64,
    pub size: u64,
}

struct Mapping {
    addr: u64,
    len: u64,
    state: page_states::PageStates,
    shared: Option<std::sync::Arc<shared::Shared>>,
}

/// Reservations owned by one address space. Drop releases them.
#[derive(Default)]
pub struct HostMap {
    // Sorted, disjoint reservations. Permission changes never move a mapping.
    maps: Vec<Mapping>,
    fast_regions: FastRegions,
}

impl Drop for HostMap {
    fn drop(&mut self) {
        self.fast_regions.clear();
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
    /// Fails when any of the range is taken. `shared_backing` uses a `memfd`
    /// reservation suitable for zero-copy GPU DMA-BUF imports.
    pub fn reserve(&mut self, addr: u64, len: u64, shared_backing: bool) -> Result<(), Fail> {
        if !page_range(addr, len) || addr.checked_add(len).is_none() {
            return Err(Fail { addr, size: len });
        }
        let shared = if shared_backing {
            Some(shared::Shared::new(len).map_err(|error| {
                eprintln!("memory: canonical shared backing failed: {error}");
                Fail { addr, size: len }
            })?)
        } else {
            None
        };
        let (kind, fd) = shared
            .as_ref()
            .map_or((MAP_PRIVATE | MAP_ANONYMOUS, -1), |backing| {
                (MAP_SHARED, backing.fd())
            });
        let flags = kind | MAP_NORESERVE | MAP_FIXED_NOREPLACE;
        let requested = addr as *mut c_void;
        let mapped = unsafe { mmap(requested, len as usize, PROT_NONE, flags, fd, 0) };
        if mapped != requested {
            if !mapped.is_null() && mapped != mmap_failed() {
                unsafe { munmap(mapped, len as usize) };
            }
            return Err(Fail { addr, size: len });
        }
        if let Err(error) = exclude_from_core(mapped, len as usize) {
            eprintln!("memory: guest mapping core exclusion {addr:#x}+{len:#x} failed: {error}");
            unsafe { munmap(mapped, len as usize) };
            return Err(Fail { addr, size: len });
        }
        if shared_backing {
            unsafe { madvise(mapped, len as usize, MADV_NOHUGEPAGE) };
        }
        let pages = (len / PAGE_SIZE) as usize;
        let position = self.maps.partition_point(|mapping| mapping.addr < addr);
        self.maps.insert(
            position,
            Mapping {
                addr,
                len,
                state: page_states::PageStates::new(pages, ST_RESERVED),
                shared,
            },
        );
        Ok(())
    }

    pub fn fast_regions(&self) -> FastRegions {
        self.fast_regions.clone()
    }

    pub(super) fn sync_fast_region_state(&self, index: usize, addr: u64, len: u64, state: u8) {
        let end = addr + len;
        if state == ST_READ || state == ST_RW {
            let mapping = &self.maps[index];
            let canon = mapping
                .shared
                .as_ref()
                .map(|s| s.address(addr - mapping.addr));
            self.fast_regions.set_region(fast_regions::FastRegion {
                start: addr,
                end,
                canonical: canon.unwrap_or(0),
                has_canonical: u8::from(canon.is_some()),
                readable: 1,
                writable: u8::from(state == ST_RW),
                _pad0: 0,
                _pad1: 0,
            });
        } else {
            self.fast_regions.remove_region(addr, end);
        }
    }

    fn find_span(&self, addr: u64, len: u64) -> Result<(usize, usize, usize), Fail> {
        if !page_range(addr, len) {
            return Err(Fail { addr, size: len });
        }
        let Some(end) = addr.checked_add(len) else {
            return Err(Fail { addr, size: len });
        };
        if let Some((index, start)) = self.locate(addr)
            && end <= self.maps[index].addr + self.maps[index].len
        {
            return Ok((index, start, (len / PAGE_SIZE) as usize));
        }
        Err(Fail { addr, size: len })
    }

    fn locate(&self, addr: u64) -> Option<(usize, usize)> {
        let next = self.maps.partition_point(|mapping| mapping.addr <= addr);
        let index = next.checked_sub(1)?;
        let mapping = &self.maps[index];
        (addr < mapping.addr + mapping.len)
            .then_some((index, ((addr - mapping.addr) / PAGE_SIZE) as usize))
    }

    fn overlapping_maps(&self, addr: u64, end: u64) -> std::ops::Range<usize> {
        let first = self
            .maps
            .partition_point(|mapping| mapping.addr + mapping.len <= addr);
        let count = self.maps[first..].partition_point(|mapping| mapping.addr < end);
        first..first + count
    }
}

fn page_range(addr: u64, len: u64) -> bool {
    len != 0 && addr % PAGE_SIZE == 0 && len % PAGE_SIZE == 0
}

fn mmap_failed() -> *mut c_void {
    usize::MAX as *mut c_void
}

fn exclude_from_core(address: *mut c_void, bytes: usize) -> std::io::Result<()> {
    // Crash dumping a sparse guest memfd can fault in its untouched pages and
    // exhaust RAM after a fail-closed abort.
    if unsafe { madvise(address, bytes, MADV_DONTDUMP) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
