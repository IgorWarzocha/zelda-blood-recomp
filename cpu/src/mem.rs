//! Guest loads and stores.
//!
//! Guest addresses are host addresses. Plain loads and stores may be unaligned.

/// `LD8`.
#[inline]
pub unsafe fn ld8(addr: u64) -> u8 {
    unsafe { (addr as *const u8).read_unaligned() }
}

/// `LD16`.
#[inline]
pub unsafe fn ld16(addr: u64) -> u16 {
    unsafe { (addr as *const u16).read_unaligned() }
}

/// `LD32`.
#[inline]
pub unsafe fn ld32(addr: u64) -> u32 {
    unsafe { (addr as *const u32).read_unaligned() }
}

/// `LD64`.
#[inline]
pub unsafe fn ld64(addr: u64) -> u64 {
    unsafe { (addr as *const u64).read_unaligned() }
}

/// `LD128`.
#[inline]
pub unsafe fn ld128(addr: u64) -> u128 {
    unsafe { (addr as *const u128).read_unaligned() }
}

/// `ST8`.
#[inline]
pub unsafe fn st8(addr: u64, val: u8) {
    unsafe { (addr as *mut u8).write_unaligned(val) }
}

/// `ST16`.
#[inline]
pub unsafe fn st16(addr: u64, val: u16) {
    unsafe { (addr as *mut u16).write_unaligned(val) }
}

/// `ST32`.
#[inline]
pub unsafe fn st32(addr: u64, val: u32) {
    unsafe { (addr as *mut u32).write_unaligned(val) }
}

/// `ST64`.
#[inline]
pub unsafe fn st64(addr: u64, val: u64) {
    unsafe { (addr as *mut u64).write_unaligned(val) }
}

/// `ST128`.
#[inline]
pub unsafe fn st128(addr: u64, val: u128) {
    unsafe { (addr as *mut u128).write_unaligned(val) }
}
