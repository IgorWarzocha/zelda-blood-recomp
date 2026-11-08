//! Lane width, saturation, and shifts for integer AdvSIMD.

use std::mem;

use crate::simd::Lop;

pub(crate) fn lmask(sz: u32) -> u64 {
    if sz >= 3 {
        u64::MAX
    } else {
        (1u64 << (8u32 << sz)) - 1
    }
}

pub(crate) fn ebits(sz: u32) -> u32 {
    8u32 << sz.min(3)
}

pub(crate) fn lsx(v: u64, sz: u32) -> i64 {
    if sz >= 3 {
        return v as i64;
    }
    let shift = 64 - ebits(sz);
    ((v << shift) as i64) >> shift
}

pub(crate) fn sat_s(v: i128, sz: u32) -> u64 {
    let bits = ebits(sz);
    let hi = (1i128 << (bits - 1)) - 1;
    let lo = -hi - 1;
    let clamped = if v > hi {
        hi
    } else if v < lo {
        lo
    } else {
        v
    };
    (clamped as u64) & lmask(sz.min(3))
}

pub(crate) fn sat_u(v: i128, sz: u32) -> u64 {
    let bits = ebits(sz);
    if bits >= 64 {
        return if v < 0 {
            0
        } else if v > i128::from(u64::MAX) {
            u64::MAX
        } else {
            v as u64
        };
    }
    let hi = (1i128 << bits) - 1;
    if v > hi {
        lmask(sz)
    } else if v < 0 {
        0
    } else {
        v as u64
    }
}

pub(crate) fn sat_uu(v: u128, sz: u32) -> u64 {
    let mask = u128::from(lmask(sz.min(3)));
    if v > mask {
        lmask(sz.min(3))
    } else {
        v as u64
    }
}

pub(crate) fn shl_i128(v: i128, shift: i32) -> i128 {
    if shift <= 0 {
        return v;
    }
    if shift >= 128 {
        return 0;
    }
    ((v as u128) << (shift as u32)) as i128
}

pub(crate) fn shl_u128(v: u64, shift: u64) -> u128 {
    if shift >= 128 {
        0
    } else {
        u128::from(v) << (shift as u32)
    }
}

pub(crate) fn lshr_s(v: i64, shift: i32, round: bool) -> i128 {
    let shift = shift.min(100);
    if shift <= 0 {
        return i128::from(v);
    }
    let v = i128::from(v);
    if round {
        (v + (1i128 << (shift - 1))) >> shift
    } else {
        v >> shift
    }
}

pub(crate) fn lshr_u(v: u64, shift: i32, round: bool) -> u128 {
    let shift = shift.min(100);
    if shift <= 0 {
        return u128::from(v);
    }
    let v = u128::from(v);
    let shift = shift as u32;
    if round {
        (v + (1u128 << (shift - 1))) >> shift
    } else {
        v >> shift
    }
}

pub(crate) fn shl_u64(v: u64, shift: u32) -> u64 {
    if shift >= 64 {
        0
    } else {
        v << shift
    }
}

pub(crate) fn shr_u64(v: u64, shift: u32) -> u64 {
    if shift >= 64 {
        0
    } else {
        v >> shift
    }
}

/// Carry-less multiply. The second value is the high half. `pmul64`.
pub fn pmul64(a: u64, b: u64) -> (u64, u64) {
    let mut lo = 0u64;
    let mut hi = 0u64;
    for bit in 0..64 {
        if (b >> bit) & 1 == 1 {
            lo ^= a << bit;
            if bit != 0 {
                hi ^= a >> (64 - bit);
            }
        }
    }
    (lo, hi)
}

pub(crate) fn decode(op: i32) -> Option<Lop> {
    if (0..=Lop::Shlli as i32).contains(&op) {
        // `Lop` is `repr(i32)`, contiguous from `Sqadd` = 0 through `Shlli`.
        Some(unsafe { mem::transmute::<i32, Lop>(op) })
    } else {
        None
    }
}

pub(crate) fn abs_diff(left: i128, right: i128) -> i128 {
    if left > right {
        left - right
    } else {
        right - left
    }
}

pub(crate) fn right(unsigned: bool, a: u64, sa: i64, shift: i32, round: bool) -> u64 {
    if unsigned {
        lshr_u(a, shift, round) as u64
    } else {
        lshr_s(sa, shift, round) as u64
    }
}
