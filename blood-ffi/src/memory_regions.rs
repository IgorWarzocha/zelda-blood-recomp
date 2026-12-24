//! Safe Rust wrapper around the Blood `memory_regions` sorted interval engine.

use crate::{check_trap, ensure_thread};

pub const NOT_FOUND: i64 = -1;
pub const ERR_GROW: i64 = -2;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct FastRegion {
    pub start: u64,
    pub end: u64,
    pub canonical: u64,
    pub has_canonical: u8,
    pub readable: u8,
    pub writable: u8,
    pub _pad0: u8,
    pub _pad1: u32,
}

const _: () = {
    assert!(std::mem::size_of::<FastRegion>() == 32);
    assert!(std::mem::align_of::<FastRegion>() == 8);
};

unsafe extern "C" {
    fn zb_mem_find_region(
        regions_ptr: *const FastRegion,
        regions_len: usize,
        start: u64,
        end: u64,
        hint0: *mut u64,
        hint1: *mut u64,
    ) -> i64;
    fn zb_mem_remove_region(
        regions_ptr: *mut FastRegion,
        regions_len: usize,
        len: u64,
        start: u64,
        end: u64,
    ) -> i64;
    fn zb_mem_set_region(
        regions_ptr: *mut FastRegion,
        regions_len: usize,
        len: u64,
        reg: *const FastRegion,
    ) -> i64;
}

#[inline]
pub fn find_region(
    regions: &[FastRegion],
    start: u64,
    end: u64,
    hint0: &mut u64,
    hint1: &mut u64,
) -> Option<usize> {
    if regions.is_empty() {
        return None;
    }
    ensure_thread();
    // SAFETY: Immutable slice and disjoint exclusive hint pointers.
    let rc = unsafe {
        zb_mem_find_region(
            regions.as_ptr(),
            regions.len(),
            start,
            end,
            hint0,
            hint1,
        )
    };
    crate::debug_check_trap("zb_mem_find_region");
    (rc >= 0).then_some(rc as usize)
}

#[inline]
pub fn remove_region(regions: &mut [FastRegion], len: usize, start: u64, end: u64) -> Option<usize> {
    ensure_thread();
    // SAFETY: Exclusive slice.
    let rc = unsafe {
        zb_mem_remove_region(
            regions.as_mut_ptr(),
            regions.len(),
            len as u64,
            start,
            end,
        )
    };
    check_trap("zb_mem_remove_region");
    (rc >= 0).then_some(rc as usize)
}

#[inline]
pub fn set_region(regions: &mut [FastRegion], len: usize, reg: FastRegion) -> Option<usize> {
    ensure_thread();
    // SAFETY: Exclusive slice and immutable `reg`.
    let rc = unsafe {
        zb_mem_set_region(regions.as_mut_ptr(), regions.len(), len as u64, &reg)
    };
    check_trap("zb_mem_set_region");
    (rc >= 0).then_some(rc as usize)
}
