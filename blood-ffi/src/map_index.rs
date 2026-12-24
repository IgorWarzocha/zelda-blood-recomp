//! Safe Rust wrapper around the Blood `map_index` flat sorted interval lookup.

use crate::ensure_thread;

pub const NOT_FOUND: i64 = -1;
pub const ERR_OVERFLOW: i64 = -2;
pub const ERR_OUT_TOO_SMALL: i64 = -3;
pub const VACANT_OWNER: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct IntervalRow {
    pub start: u64,
    pub end: u64,
    pub owner_idx: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Segment {
    pub lo: u64,
    pub hi: u64,
    pub owner_idx: u32,
    pub is_vacant: u32,
}

const _: () = {
    assert!(std::mem::size_of::<IntervalRow>() == 24);
    assert!(std::mem::align_of::<IntervalRow>() == 8);
    assert!(std::mem::size_of::<Segment>() == 24);
    assert!(std::mem::align_of::<Segment>() == 8);
};

unsafe extern "C" {
    fn zb_map_find_covering(rows_ptr: *const IntervalRow, rows_len: usize, va: u64) -> i64;
    fn zb_map_find_covering_span(
        rows_ptr: *const IntervalRow,
        rows_len: usize,
        start: u64,
        len: u64,
    ) -> i64;
    fn zb_map_scan_covered(
        rows_ptr: *const IntervalRow,
        rows_len: usize,
        start: u64,
        len: u64,
        out_ptr: *mut Segment,
        out_len: usize,
    ) -> i64;
}

#[inline]
pub fn find_covering(rows: &[IntervalRow], va: u64) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    ensure_thread();
    // SAFETY: Immutable slice only.
    let rc = unsafe { zb_map_find_covering(rows.as_ptr(), rows.len(), va) };
    crate::debug_check_trap("zb_map_find_covering");
    (rc >= 0).then_some(rc as usize)
}

#[inline]
pub fn find_covering_span(rows: &[IntervalRow], start: u64, len: u64) -> Result<Option<usize>, ()> {
    if rows.is_empty() || len == 0 {
        return Ok(None);
    }
    ensure_thread();
    // SAFETY: Immutable slice only.
    let rc = unsafe { zb_map_find_covering_span(rows.as_ptr(), rows.len(), start, len) };
    crate::debug_check_trap("zb_map_find_covering_span");
    if rc == ERR_OVERFLOW {
        Err(())
    } else if rc >= 0 {
        Ok(Some(rc as usize))
    } else {
        Ok(None)
    }
}

#[inline]
pub fn scan_covered(
    rows: &[IntervalRow],
    start: u64,
    len: u64,
    out: &mut [Segment],
) -> i64 {
    if len == 0 {
        return 0;
    }
    ensure_thread();
    // SAFETY: Disjoint immutable `rows` and exclusive `out`.
    let rc = unsafe {
        zb_map_scan_covered(
            rows.as_ptr(),
            rows.len(),
            start,
            len,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    crate::debug_check_trap("zb_map_scan_covered");
    rc
}
