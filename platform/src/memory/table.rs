//! One byte per guest page below the reservation limit. The mapping is
//! `MAP_NORESERVE`, so only the pages this process touches cost memory.

use std::sync::atomic::{AtomicPtr, AtomicU8, Ordering};

use parking_lot::Mutex;

use crate::PAGE_SIZE;

static LOCK: Mutex<()> = Mutex::new(());

pub(crate) const LIMIT: u64 = crate::ADDRESS_SPACE_END;
pub(crate) const PAGE: u64 = PAGE_SIZE;

pub(crate) const FREE: u8 = 0;
pub(crate) const RESERVED: u8 = 1;
pub(crate) const NONE: u8 = 2;

static PSTATE: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) fn ensure() -> *mut u8 {
    let existing = PSTATE.load(Ordering::Acquire);
    if !existing.is_null() {
        return existing;
    }
    let bytes = (LIMIT / PAGE) as usize;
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

pub(crate) fn base() -> *mut u8 {
    PSTATE.load(Ordering::Acquire)
}

pub(crate) fn set(addr: u64, len: u64, value: u8) {
    let table = base();
    if table.is_null() || addr >= LIMIT {
        return;
    }
    let start = addr / PAGE;
    let pages = len.saturating_add(PAGE - 1) / PAGE;
    let room = (LIMIT / PAGE).saturating_sub(start);
    let count = pages.min(room);
    for page in 0..count {
        // Relaxed: the vm lock covers reserve, and a byte store is the record.
        unsafe {
            AtomicU8::from_ptr(table.add((start + page) as usize)).store(value, Ordering::Relaxed)
        };
    }
}

pub(crate) fn byte(page: u64) -> u8 {
    let table = base();
    if table.is_null() {
        return FREE;
    }
    unsafe { AtomicU8::from_ptr(table.add(page as usize)).load(Ordering::Relaxed) }
}

pub(crate) fn lock() -> &'static Mutex<()> {
    &LOCK
}
