//! Bit manipulation and integer division from `runtime/cpu.h`.
//!
//! Division by zero returns 0. Signed division of the minimum value by -1
//! returns the dividend. Both match the helpers the lifter emits.

#![forbid(unsafe_code)]

/// `clz64`. A zero input returns 64.
#[inline]
pub const fn clz64(v: u64) -> u64 {
    v.leading_zeros() as u64
}

/// `clz32`. A zero input returns 32.
#[inline]
pub const fn clz32(v: u32) -> u32 {
    v.leading_zeros()
}

/// `cls64`. Leading sign bits, not counting the sign bit itself.
#[inline]
pub const fn cls64(v: u64) -> u64 {
    clz64(v ^ ((v as i64) >> 1) as u64).wrapping_sub(1)
}

/// `cls32`.
#[inline]
pub const fn cls32(v: u32) -> u32 {
    clz32(v ^ ((v as i32) >> 1) as u32).wrapping_sub(1)
}

/// `rbit64`.
#[inline]
pub const fn rbit64(v: u64) -> u64 {
    v.reverse_bits()
}

/// `rbit32`.
#[inline]
pub const fn rbit32(v: u32) -> u32 {
    v.reverse_bits()
}

/// `rev16_32`. Swap the bytes inside each 16-bit half of a 32-bit word.
#[inline]
pub const fn rev16_32(v: u32) -> u32 {
    ((v & 0x00ff_00ff) << 8) | ((v >> 8) & 0x00ff_00ff)
}

/// `rev16_64`.
#[inline]
pub const fn rev16_64(v: u64) -> u64 {
    ((v & 0x00ff_00ff_00ff_00ff) << 8) | ((v >> 8) & 0x00ff_00ff_00ff_00ff)
}

/// `rev32_64`. Byte-swap each 32-bit half. This is not a full 64-bit byte swap.
#[inline]
pub const fn rev32_64(v: u64) -> u64 {
    let lo = (v as u32).swap_bytes() as u64;
    let hi = ((v >> 32) as u32).swap_bytes() as u64;
    lo | (hi << 32)
}

/// `ROR64`. The shift count is taken modulo 64.
#[inline]
pub const fn ror64(v: u64, r: u32) -> u64 {
    v.rotate_right(r)
}

/// `ROR32`.
#[inline]
pub const fn ror32(v: u32, r: u32) -> u32 {
    v.rotate_right(r)
}

/// `udiv64`. The divisor 0 returns 0.
#[inline]
pub const fn udiv64(a: u64, b: u64) -> u64 {
    if b == 0 { 0 } else { a / b }
}

/// `udiv32`.
#[inline]
pub const fn udiv32(a: u32, b: u32) -> u32 {
    if b == 0 { 0 } else { a / b }
}

/// `sdiv64`. Truncates toward zero. `i64::MIN / -1` returns `i64::MIN`.
#[inline]
pub const fn sdiv64(a: u64, b: u64) -> u64 {
    if b == 0 {
        return 0;
    }
    let sa = a as i64;
    let sb = b as i64;
    if sa == i64::MIN && sb == -1 {
        return a;
    }
    sa.wrapping_div(sb) as u64
}

/// `sdiv32`.
#[inline]
pub const fn sdiv32(a: u32, b: u32) -> u32 {
    if b == 0 {
        return 0;
    }
    let sa = a as i32;
    let sb = b as i32;
    if sa == i32::MIN && sb == -1 {
        return a;
    }
    sa.wrapping_div(sb) as u32
}
