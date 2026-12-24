//! Safe Rust wrapper around Blood `tiling` GOB addressing and interval algebra.

use std::ops::Range;

use crate::{debug_check_trap, ensure_thread};

pub const ERR_INVALID: i64 = -1;
pub const ERR_OUT_TOO_SMALL: i64 = -2;
pub const MAX_RAW_HAZARDS: usize = 128;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct LevelGeom {
    pub base: u64,
    pub row_bytes: u32,
    pub rows: u32,
    pub slices: u32,
    pub tile_h: u32,
    pub tile_d: u32,
    pub block_bytes: u32,
    pub block_width: u32,
    pub block_height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct WindowIn {
    pub origin_x: u32,
    pub origin_y: u32,
    pub origin_z: u32,
    pub row: u32,
    pub rows: u32,
    pub depth: u32,
    pub size: u32,
    pub img_off_x: u32,
    pub img_off_y: u32,
    pub img_off_z: u32,
    pub img_ext_x: u32,
    pub img_ext_y: u32,
    pub img_ext_z: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct WindowOut {
    pub origin_x: u32,
    pub origin_y: u32,
    pub origin_z: u32,
    pub row: u32,
    pub rows: u32,
    pub size: u32,
    pub img_off_x: u32,
    pub img_off_y: u32,
    pub img_off_z: u32,
    pub img_ext_x: u32,
    pub img_ext_y: u32,
    pub img_ext_z: u32,
}

const _: () = {
    assert!(std::mem::size_of::<ByteRange>() == 16);
    assert!(std::mem::align_of::<ByteRange>() == 8);
    assert!(std::mem::size_of::<LevelGeom>() == 40);
    assert!(std::mem::align_of::<LevelGeom>() == 8);
    assert!(std::mem::size_of::<WindowIn>() == 52);
    assert!(std::mem::align_of::<WindowIn>() == 4);
    assert!(std::mem::size_of::<WindowOut>() == 48);
    assert!(std::mem::align_of::<WindowOut>() == 4);
};

unsafe extern "C" {
    fn zb_tiling_block_linear_offset(
        x: u32,
        y: u32,
        z: u32,
        row_bytes: u32,
        rows: u32,
        tile_h: u32,
        tile_d: u32,
    ) -> i64;
    fn zb_tiling_valid_ranges(ranges_ptr: *const ByteRange, ranges_len: usize) -> u32;
    fn zb_tiling_intersects(
        a_ptr: *const ByteRange,
        a_len: usize,
        b_ptr: *const ByteRange,
        b_len: usize,
    ) -> u32;
    fn zb_tiling_covered_bytes(
        a_ptr: *const ByteRange,
        a_len: usize,
        b_ptr: *const ByteRange,
        b_len: usize,
    ) -> u64;
    fn zb_tiling_merge_ranges(runs_ptr: *mut ByteRange, runs_len: usize) -> u64;
    fn zb_tiling_intersect_ranges(
        a_ptr: *const ByteRange,
        a_len: usize,
        b_ptr: *const ByteRange,
        b_len: usize,
        out_ptr: *mut ByteRange,
        out_len: usize,
    ) -> i64;
    fn zb_tiling_word_runs(
        exact_ptr: *const ByteRange,
        exact_len: usize,
        base: u64,
        out_ptr: *mut ByteRange,
        out_len: usize,
    ) -> i64;
    fn zb_tiling_coverage(
        g: *const LevelGeom,
        stride: u32,
        ox: u32,
        oy: u32,
        oz: u32,
        w_row: u32,
        w_rows: u32,
        w_slices: u32,
        out_ptr: *mut ByteRange,
        out_len: usize,
    ) -> i64;
    fn zb_tiling_narrow_window(
        g: *const LevelGeom,
        stride: u32,
        w_in: *const WindowIn,
        chunk_min: u64,
        chunk_max: u64,
        mask_ptr: *const ByteRange,
        mask_len: usize,
        out: *mut WindowOut,
    ) -> i64;
}

#[inline]
pub fn block_linear_offset(
    x: u32,
    y: u32,
    z: u32,
    row_bytes: u32,
    rows: u32,
    tile_h: u32,
    tile_d: u32,
) -> Option<u64> {
    ensure_thread();
    // SAFETY: Scalar-only pure C-ABI call (no pointers, no trap guard).
    let off = unsafe { zb_tiling_block_linear_offset(x, y, z, row_bytes, rows, tile_h, tile_d) };
    (off >= 0).then_some(off as u64)
}

#[inline]
fn with_byte_ranges<R>(src: &[Range<u64>], f: impl FnOnce(&[ByteRange]) -> R) -> R {
    if src.len() <= 64 {
        let mut buf = [ByteRange::default(); 64];
        for (dst, r) in buf.iter_mut().zip(src.iter()) {
            *dst = ByteRange {
                start: r.start,
                end: r.end,
            };
        }
        f(&buf[..src.len()])
    } else {
        let vec: Vec<ByteRange> = src
            .iter()
            .map(|r| ByteRange {
                start: r.start,
                end: r.end,
            })
            .collect();
        f(&vec)
    }
}

pub fn valid_ranges(ranges: &[Range<u64>]) -> bool {
    if ranges.is_empty() {
        return true;
    }
    ensure_thread();
    with_byte_ranges(ranges, |br| {
        let rc = unsafe { zb_tiling_valid_ranges(br.as_ptr(), br.len()) };
        debug_check_trap("zb_tiling_valid_ranges");
        rc != 0
    })
}

pub fn intersects(a: &[Range<u64>], b: &[Range<u64>]) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    ensure_thread();
    with_byte_ranges(a, |ba| {
        with_byte_ranges(b, |bb| {
            let rc = unsafe { zb_tiling_intersects(ba.as_ptr(), ba.len(), bb.as_ptr(), bb.len()) };
            debug_check_trap("zb_tiling_intersects");
            rc != 0
        })
    })
}

pub fn covered_bytes(a: &[Range<u64>], b: &[Range<u64>]) -> u64 {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    ensure_thread();
    with_byte_ranges(a, |ba| {
        with_byte_ranges(b, |bb| {
            let bytes =
                unsafe { zb_tiling_covered_bytes(ba.as_ptr(), ba.len(), bb.as_ptr(), bb.len()) };
            debug_check_trap("zb_tiling_covered_bytes");
            bytes
        })
    })
}

pub fn merge_ranges(runs: Vec<Range<u64>>) -> Vec<Range<u64>> {
    if runs.len() <= 1 {
        return runs;
    }
    ensure_thread();
    let mut br: Vec<ByteRange> = runs
        .into_iter()
        .map(|r| ByteRange {
            start: r.start,
            end: r.end,
        })
        .collect();
    let n = unsafe { zb_tiling_merge_ranges(br.as_mut_ptr(), br.len()) } as usize;
    debug_check_trap("zb_tiling_merge_ranges");
    br.truncate(n);
    br.into_iter().map(|r| r.start..r.end).collect()
}

pub fn intersect_ranges(a: &[Range<u64>], b: &[Range<u64>]) -> Vec<Range<u64>> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    ensure_thread();
    with_byte_ranges(a, |ba| {
        with_byte_ranges(b, |bb| {
            let mut out = vec![ByteRange::default(); a.len().saturating_add(b.len()).max(16)];
            loop {
                let rc = unsafe {
                    zb_tiling_intersect_ranges(
                        ba.as_ptr(),
                        ba.len(),
                        bb.as_ptr(),
                        bb.len(),
                        out.as_mut_ptr(),
                        out.len(),
                    )
                };
                debug_check_trap("zb_tiling_intersect_ranges");
                if rc >= 0 {
                    out.truncate(rc as usize);
                    return out.into_iter().map(|r| r.start..r.end).collect();
                }
                out.resize(out.len() * 2, ByteRange::default());
            }
        })
    })
}

pub fn word_runs(exact: &[Range<u64>], base: u64) -> Vec<Range<u64>> {
    if exact.is_empty() {
        return Vec::new();
    }
    ensure_thread();
    with_byte_ranges(exact, |be| {
        let mut out = [ByteRange::default(); MAX_RAW_HAZARDS];
        let rc = unsafe {
            zb_tiling_word_runs(be.as_ptr(), be.len(), base, out.as_mut_ptr(), out.len())
        };
        debug_check_trap("zb_tiling_word_runs");
        if rc <= 0 {
            Vec::new()
        } else {
            out[..rc as usize].iter().map(|r| r.start..r.end).collect()
        }
    })
}

pub fn coverage(
    g: LevelGeom,
    stride: u32,
    origin: [u32; 3],
    extent: [u32; 3],
) -> Option<Vec<Range<u64>>> {
    ensure_thread();
    let mut stack = [ByteRange::default(); 256];
    let rc = unsafe {
        zb_tiling_coverage(
            &g,
            stride,
            origin[0],
            origin[1],
            origin[2],
            extent[0],
            extent[1],
            extent[2],
            stack.as_mut_ptr(),
            stack.len(),
        )
    };
    debug_check_trap("zb_tiling_coverage");
    if rc == ERR_INVALID {
        return None;
    }
    if rc >= 0 {
        return Some(stack[..rc as usize].iter().map(|r| r.start..r.end).collect());
    }
    let mut cap = 1024usize;
    loop {
        let mut heap = vec![ByteRange::default(); cap];
        let rc2 = unsafe {
            zb_tiling_coverage(
                &g,
                stride,
                origin[0],
                origin[1],
                origin[2],
                extent[0],
                extent[1],
                extent[2],
                heap.as_mut_ptr(),
                heap.len(),
            )
        };
        debug_check_trap("zb_tiling_coverage");
        if rc2 == ERR_INVALID {
            return None;
        }
        if rc2 >= 0 {
            heap.truncate(rc2 as usize);
            return Some(heap.into_iter().map(|r| r.start..r.end).collect());
        }
        cap *= 2;
    }
}

pub fn narrow_window(
    g: LevelGeom,
    stride: u32,
    w_in: WindowIn,
    chunk_min: u64,
    chunk_max: u64,
    mask: &[Range<u64>],
) -> Option<WindowOut> {
    if mask.is_empty() {
        return None;
    }
    ensure_thread();
    with_byte_ranges(mask, |bm| {
        let mut out = WindowOut::default();
        let rc = unsafe {
            zb_tiling_narrow_window(
                &g,
                stride,
                &w_in,
                chunk_min,
                chunk_max,
                bm.as_ptr(),
                bm.len(),
                &mut out,
            )
        };
        debug_check_trap("zb_tiling_narrow_window");
        (rc == 1).then_some(out)
    })
}
