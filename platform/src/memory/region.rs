//! Reservations at fixed addresses. Commit is read-write protection, decommit
//! drops the pages with `MADV_DONTNEED` and seals them again.

use super::watch;
use crate::{Address, PAGE_SIZE, Result, os};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicPtr, AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protect {
    None,
    Read,
    ReadWrite,
}

/// State of one page, and how far that state runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageState {
    /// Not reserved by this process.
    Free,
    Reserved,
    Committed(Protect),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageRun {
    pub state: PageState,
    /// End of the run of pages in `state`, at most the limit that was asked.
    pub end: Address,
}

/// Reserves `[addr, addr + len)` inaccessible, exactly there.
pub fn reserve(addr: Address, len: u64, watch_writes: bool) -> Result<()> {
    let _guard = lock().lock();
    reserve_locked(addr.raw(), len, watch_writes)
}

fn reserve_locked(addr: u64, len: u64, watch_writes: bool) -> Result<()> {
    let table = ensure();
    let end = match addr.checked_add(len) {
        Some(end) if end <= LIMIT && !table.is_null() => end,
        _ => return Err(crate::Error::Unavailable),
    };
    let _ = end;
    if watch_writes {
        watch::open();
    }
    let mapped = unsafe {
        libc::mmap(
            addr as *mut libc::c_void,
            len as usize,
            libc::PROT_NONE,
            libc::MAP_PRIVATE
                | libc::MAP_ANONYMOUS
                | libc::MAP_NORESERVE
                | libc::MAP_FIXED_NOREPLACE,
            -1,
            0,
        )
    };
    if mapped == libc::MAP_FAILED {
        return os::fail();
    }
    if mapped as u64 != addr {
        unsafe { libc::munmap(mapped, len as usize) };
        return Err(crate::Error::Unavailable);
    }
    set(addr, len, RESERVED);
    if watch_writes {
        unsafe { libc::madvise(mapped, len as usize, libc::MADV_NOHUGEPAGE) };
        watch::arm(addr, len);
    }
    Ok(())
}

/// Read-write memory anywhere, zero-filled, backed as pages are first written.
pub fn alloc_permanent(len: usize) -> Result<&'static mut [u8]> {
    let mapped = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
            -1,
            0,
        )
    };
    if mapped == libc::MAP_FAILED {
        return os::fail();
    }
    // Kept until process exit, matching plat_mem_alloc.
    Ok(unsafe { std::slice::from_raw_parts_mut(mapped as *mut u8, len) })
}

pub fn commit(addr: Address, len: usize) -> Result<()> {
    protect_raw(
        addr.raw(),
        len,
        libc::PROT_READ | libc::PROT_WRITE,
        NONE + 2,
    )
}

pub fn decommit(addr: Address, len: u64) -> Result<()> {
    let ptr = addr.raw() as *mut libc::c_void;
    if unsafe { libc::madvise(ptr, len as usize, libc::MADV_DONTNEED) } != 0 {
        return os::fail();
    }
    if unsafe { libc::mprotect(ptr, len as usize, libc::PROT_NONE) } != 0 {
        return os::fail();
    }
    set(addr.raw(), len, RESERVED);
    Ok(())
}

pub fn protect(addr: Address, len: u64, protect: Protect) -> Result<()> {
    let (bits, mark) = match protect {
        Protect::ReadWrite => (libc::PROT_READ | libc::PROT_WRITE, NONE + 2),
        Protect::Read => (libc::PROT_READ, NONE + 1),
        Protect::None => (libc::PROT_NONE, NONE),
    };
    protect_raw(addr.raw(), len as usize, bits, mark)
}

fn protect_raw(addr: u64, len: usize, bits: libc::c_int, mark: u8) -> Result<()> {
    if unsafe { libc::mprotect(addr as *mut libc::c_void, len, bits) } != 0 {
        return os::fail();
    }
    set(addr, len as u64, mark);
    Ok(())
}

pub fn page_state(addr: Address, limit: Address) -> Result<PageRun> {
    let raw = addr.raw();
    let asked = limit.raw();
    if base().is_null() || raw >= LIMIT {
        return Ok(PageRun {
            state: PageState::Free,
            end: limit,
        });
    }
    let lim = asked.min(LIMIT);
    let mut page = raw / PAGE_SIZE;
    let value = byte(page);
    while (page + 1) * PAGE_SIZE < lim && byte(page + 1) == value {
        page += 1;
    }
    let end = ((page + 1) * PAGE_SIZE).min(lim);
    Ok(PageRun {
        state: decode(value),
        end: Address::from_raw(end),
    })
}

fn decode(value: u8) -> PageState {
    match value {
        FREE => PageState::Free,
        RESERVED => PageState::Reserved,
        NONE => PageState::Committed(Protect::None),
        3 => PageState::Committed(Protect::Read),
        4 => PageState::Committed(Protect::ReadWrite),
        _ => PageState::Free,
    }
}

// One byte per guest page below the reservation limit. The mapping is
// MAP_NORESERVE, so only the pages this process touches cost memory.
static LOCK: Mutex<()> = Mutex::new(());

const LIMIT: u64 = crate::ADDRESS_SPACE_END;

const FREE: u8 = 0;
const RESERVED: u8 = 1;
const NONE: u8 = 2;

static PSTATE: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());

fn ensure() -> *mut u8 {
    let existing = PSTATE.load(Ordering::Acquire);
    if !existing.is_null() {
        return existing;
    }
    let bytes = (LIMIT / PAGE_SIZE) as usize;
    let mapped = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
            -1,
            0,
        )
    };
    if mapped == libc::MAP_FAILED {
        return std::ptr::null_mut();
    }
    PSTATE.store(mapped as *mut u8, Ordering::Release);
    mapped as *mut u8
}

fn base() -> *mut u8 {
    PSTATE.load(Ordering::Acquire)
}

fn set(addr: u64, len: u64, value: u8) {
    let table = base();
    if table.is_null() || addr >= LIMIT {
        return;
    }
    let start = addr / PAGE_SIZE;
    let pages = len.saturating_add(PAGE_SIZE - 1) / PAGE_SIZE;
    let room = (LIMIT / PAGE_SIZE).saturating_sub(start);
    let count = pages.min(room);
    for page in 0..count {
        // Relaxed: the vm lock covers reserve, and a byte store is the record.
        unsafe {
            AtomicU8::from_ptr(table.add((start + page) as usize)).store(value, Ordering::Relaxed)
        };
    }
}

fn byte(page: u64) -> u8 {
    let table = base();
    if table.is_null() {
        return FREE;
    }
    unsafe { AtomicU8::from_ptr(table.add(page as usize)).load(Ordering::Relaxed) }
}

fn lock() -> &'static Mutex<()> {
    &LOCK
}
