//! Linux mappings for the identity guest address space.
//!
//! Fixed identity reservations use `mprotect` for guest permissions. Watched
//! ranges have shared backing and a separate canonical publication view.
//!
//! Flag values are the Linux ABI. libc supplies the symbols; libstd already
//! links it.

#![allow(unsafe_code)]

mod bytes;
mod canonical;
mod cpu_io;
mod cpu_watch;
mod guard;
mod guard_linux;
mod native_watch;
mod page_states;
mod pinned;
mod protect;
mod shared;
mod synchronous;

pub(crate) use bytes::{
    load_u8, load_u16, load_u32, load_u64, store_u8, store_u16, store_u32, store_u64,
};
pub use canonical::{CanonicalView, HostImportLease};
pub(crate) use cpu_watch::ReadGeneration;
pub use cpu_watch::{
    CpuAsyncWatchSpan, CpuSourceBytes, CpuSourceChanges, CpuSourceLease, CpuSourceStamp,
    CpuSourceStatus, CpuWatchCounts, CpuWriteCheckpoint, CpuWriteObservation, CpuWriteStamp,
};
pub use guard::{
    CpuGuard, CpuGuardBroker, CpuGuardFault, CpuGuardOwner, CpuGuardProgress, CpuGuardWake,
};

use std::ffi::c_void;
use std::os::raw::c_int;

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
    watch: bool,
    has_watched_pages: bool,
    state: page_states::PageStates,
    dirty: Vec<u64>,
    native: bool,
    watch_failed: bool,
    identity: std::sync::Arc<()>,
    observation_topology: u64,
    cpu_epochs: cpu_watch::PageEpochs,
    cpu_receipt_bounds: Option<(u64, u64)>,
    source_epochs: cpu_watch::PageEpochs,
    canonical_epochs: cpu_watch::CanonicalEpochs,
    shared: Option<std::sync::Arc<shared::Shared>>,
}

/// Reservations owned by one address space. Drop releases them.
#[derive(Default)]
pub struct HostMap {
    // Sorted, disjoint reservations. Permission changes never move a mapping.
    maps: Vec<Mapping>,
    pins: std::collections::HashMap<u64, (u64, u64, bool)>,
    has_cpu_source_receipts: bool,
    next_pin: u64,
    native_watch: Option<native_watch::NativeWatch>,
    watch_attempted: bool,
}

impl Drop for HostMap {
    fn drop(&mut self) {
        if let Some(watcher) = &self.native_watch {
            watcher.guard().clear_fast_regions();
        }
        for mapping in &self.maps {
            if mapping.native {
                self.native_watch
                    .as_ref()
                    .expect("native watcher")
                    .guard()
                    .remove_view(mapping.addr);
            }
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
        if !page_range(addr, len) || addr.checked_add(len).is_none() {
            return Err(Fail { addr, size: len });
        }
        let shared = if watch {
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
                (1, backing.fd())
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
        if watch {
            unsafe { madvise(mapped, len as usize, MADV_NOHUGEPAGE) };
        }
        if watch && !self.watch_attempted {
            self.watch_attempted = true;
            match native_watch::NativeWatch::open() {
                Ok(watcher) => {
                    eprintln!(
                        "memory: native CPU write watch uses Linux async userfaultfd + PAGEMAP_SCAN"
                    );
                    let guard = watcher.guard();
                    for existing in &self.maps {
                        Self::sync_mapping_fast_regions(&guard, existing);
                    }
                    self.native_watch = Some(watcher);
                }
                Err(error) => eprintln!(
                    "memory: native CPU write watch unavailable ({error}); untracked ranges remain eager"
                ),
            }
        }
        let native = if watch && let Some(watcher) = &self.native_watch {
            match watcher.register(addr, len) {
                Ok(()) => true,
                Err(error) => {
                    eprintln!(
                        "memory: native write watch registration {addr:#x}+{len:#x} failed ({error}); range remains eager"
                    );
                    false
                }
            }
        } else {
            false
        };
        let pages = (len / PAGE_SIZE) as usize;
        if native {
            self.native_watch
                .as_ref()
                .expect("native watcher")
                .guard()
                .add_view(
                    addr,
                    len,
                    shared.as_ref().expect("shared watched mapping").address(0),
                )
                .map_err(|_| {
                    unsafe { munmap(mapped, len as usize) };
                    Fail { addr, size: len }
                })?;
        }
        let dirty_words = if watch { pages.div_ceil(64) } else { 0 };
        let position = self.maps.partition_point(|mapping| mapping.addr < addr);
        self.maps.insert(
            position,
            Mapping {
                addr,
                len,
                watch,
                has_watched_pages: false,
                state: page_states::PageStates::new(pages, ST_RESERVED),
                dirty: vec![0; dirty_words],
                native,
                watch_failed: false,
                identity: std::sync::Arc::new(()),
                observation_topology: 0,
                cpu_epochs: Default::default(),
                cpu_receipt_bounds: None,
                source_epochs: Default::default(),
                canonical_epochs: Default::default(),
                shared,
            },
        );
        Ok(())
    }

    pub fn cpu_guard(&self) -> Option<CpuGuard> {
        self.native_watch.as_ref().map(|watcher| watcher.guard())
    }

    fn sync_mapping_fast_regions(guard: &CpuGuard, mapping: &Mapping) {
        mapping.state.visit_runs(|first, end, state| {
            let start_addr = mapping.addr + (first as u64) * PAGE_SIZE;
            let end_addr = mapping.addr + (end as u64) * PAGE_SIZE;
            if state == ST_READ || state == ST_RW {
                guard.set_fast_region(guard::FastRegion {
                    start: start_addr,
                    end: end_addr,
                    canonical: mapping
                        .shared
                        .as_ref()
                        .map(|s| s.address(start_addr - mapping.addr)),
                    readable: true,
                    writable: state == ST_RW,
                    native: mapping.native,
                    watch: mapping.watch,
                });
            }
        });
    }

    pub(super) fn sync_fast_region_state(&self, index: usize, addr: u64, len: u64, state: u8) {
        let Some(guard) = self.cpu_guard() else {
            return;
        };
        let end = addr + len;
        if state == ST_READ || state == ST_RW {
            let mapping = &self.maps[index];
            guard.set_fast_region(guard::FastRegion {
                start: addr,
                end,
                canonical: mapping
                    .shared
                    .as_ref()
                    .map(|s| s.address(addr - mapping.addr)),
                readable: true,
                writable: state == ST_RW,
                native: mapping.native,
                watch: mapping.watch,
            });
        } else {
            guard.remove_fast_region(addr, end);
        }
    }

    pub(super) fn mark_watched_pages(&mut self, index: usize, lo: u64, hi: u64) {
        self.maps[index].has_watched_pages = true;
        if let Some(guard) = self.cpu_guard() {
            guard.mark_watched_range(lo, hi);
        }
    }

    pub(crate) fn guarded(&self, addr: u64, len: u64) -> bool {
        self.cpu_guard()
            .is_some_and(|guard| guard.overlaps(addr, len))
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
    // exhaust RAM after a fail-closed abort. Both guest and canonical aliases
    // stay excluded; host stacks/objects and explicit game captures remain.
    if unsafe { madvise(address, bytes, MADV_DONTDUMP) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
