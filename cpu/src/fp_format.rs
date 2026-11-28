//! Float format used by the scalar FP helpers.
//!
//! One implementation each for `f32` and `f64`. The bit layout is IEEE-754.

use crate::simd::{FPCR_DN, FPCR_FZ};
use crate::state::Cpu;

pub(crate) trait Fp: Copy + PartialEq + PartialOrd {
    const NB: u32;
    const EB: u32;
    const MB: u32;
    const LANE_ONES: u64;

    fn bits(self) -> u64;
    fn pack(bits: u64) -> Self;
    fn add(self, rhs: Self) -> Self;
    fn sub(self, rhs: Self) -> Self;
    fn mul(self, rhs: Self) -> Self;
    fn div(self, rhs: Self) -> Self;
    fn madd(self, factor: Self, addend: Self) -> Self;
    fn sqrt(self) -> Self;
    fn neg(self) -> Self;
    fn abs(self) -> Self;
    fn ties_even(self) -> Self;
    fn ceil(self) -> Self;
    fn floor(self) -> Self;
    fn trunc(self) -> Self;
    fn away(self) -> Self;
    fn is_nan(self) -> bool;
    fn is_infinite(self) -> bool;
    fn zero() -> Self;
    fn two() -> Self;
    fn three() -> Self;
    fn half() -> Self;
    fn three_halves() -> Self;
    fn from_f64(value: f64) -> Self;
    fn from_u32(value: u32) -> Self;
    fn from_u64(value: u64) -> Self;
    fn from_i32(value: i32) -> Self;
    fn from_i64(value: i64) -> Self;
    fn as_u32(self) -> u32;
    fn as_u64(self) -> u64;
    fn as_i32(self) -> i32;
    fn as_i64(self) -> i64;
}

impl Fp for f32 {
    const NB: u32 = 32;
    const EB: u32 = 8;
    const MB: u32 = 23;
    const LANE_ONES: u64 = 0xffff_ffff;

    fn bits(self) -> u64 {
        u64::from(f32::to_bits(self))
    }
    fn pack(bits: u64) -> Self {
        f32::from_bits(bits as u32)
    }
    fn add(self, rhs: Self) -> Self {
        self + rhs
    }
    fn sub(self, rhs: Self) -> Self {
        self - rhs
    }
    fn mul(self, rhs: Self) -> Self {
        self * rhs
    }
    fn div(self, rhs: Self) -> Self {
        self / rhs
    }
    fn madd(self, factor: Self, addend: Self) -> Self {
        self.mul_add(factor, addend)
    }
    fn sqrt(self) -> Self {
        f32::sqrt(self)
    }
    fn neg(self) -> Self {
        f32::from_bits(f32::to_bits(self) ^ 0x8000_0000)
    }
    fn abs(self) -> Self {
        f32::from_bits(f32::to_bits(self) & !0x8000_0000)
    }
    fn ties_even(self) -> Self {
        self.round_ties_even()
    }
    fn ceil(self) -> Self {
        self.ceil()
    }
    fn floor(self) -> Self {
        self.floor()
    }
    fn trunc(self) -> Self {
        self.trunc()
    }
    fn away(self) -> Self {
        self.round()
    }
    fn is_nan(self) -> bool {
        f32::is_nan(self)
    }
    fn is_infinite(self) -> bool {
        f32::is_infinite(self)
    }
    fn zero() -> Self {
        0.0
    }
    fn two() -> Self {
        2.0
    }
    fn three() -> Self {
        3.0
    }
    fn half() -> Self {
        0.5
    }
    fn three_halves() -> Self {
        1.5
    }
    fn from_f64(value: f64) -> Self {
        value as f32
    }
    fn from_u32(value: u32) -> Self {
        value as f32
    }
    fn from_u64(value: u64) -> Self {
        value as f32
    }
    fn from_i32(value: i32) -> Self {
        value as f32
    }
    fn from_i64(value: i64) -> Self {
        value as f32
    }
    fn as_u32(self) -> u32 {
        self as u32
    }
    fn as_u64(self) -> u64 {
        self as u64
    }
    fn as_i32(self) -> i32 {
        self as i32
    }
    fn as_i64(self) -> i64 {
        self as i64
    }
}

impl Fp for f64 {
    const NB: u32 = 64;
    const EB: u32 = 11;
    const MB: u32 = 52;
    const LANE_ONES: u64 = u64::MAX;

    fn bits(self) -> u64 {
        f64::to_bits(self)
    }
    fn pack(bits: u64) -> Self {
        f64::from_bits(bits)
    }
    fn add(self, rhs: Self) -> Self {
        self + rhs
    }
    fn sub(self, rhs: Self) -> Self {
        self - rhs
    }
    fn mul(self, rhs: Self) -> Self {
        self * rhs
    }
    fn div(self, rhs: Self) -> Self {
        self / rhs
    }
    fn madd(self, factor: Self, addend: Self) -> Self {
        self.mul_add(factor, addend)
    }
    fn sqrt(self) -> Self {
        f64::sqrt(self)
    }
    fn neg(self) -> Self {
        f64::from_bits(f64::to_bits(self) ^ (1u64 << 63))
    }
    fn abs(self) -> Self {
        f64::from_bits(f64::to_bits(self) & !(1u64 << 63))
    }
    fn ties_even(self) -> Self {
        self.round_ties_even()
    }
    fn ceil(self) -> Self {
        self.ceil()
    }
    fn floor(self) -> Self {
        self.floor()
    }
    fn trunc(self) -> Self {
        self.trunc()
    }
    fn away(self) -> Self {
        self.round()
    }
    fn is_nan(self) -> bool {
        f64::is_nan(self)
    }
    fn is_infinite(self) -> bool {
        f64::is_infinite(self)
    }
    fn zero() -> Self {
        0.0
    }
    fn two() -> Self {
        2.0
    }
    fn three() -> Self {
        3.0
    }
    fn half() -> Self {
        0.5
    }
    fn three_halves() -> Self {
        1.5
    }
    fn from_f64(value: f64) -> Self {
        value
    }
    fn from_u32(value: u32) -> Self {
        f64::from(value)
    }
    fn from_u64(value: u64) -> Self {
        value as f64
    }
    fn from_i32(value: i32) -> Self {
        f64::from(value)
    }
    fn from_i64(value: i64) -> Self {
        value as f64
    }
    fn as_u32(self) -> u32 {
        self as u32
    }
    fn as_u64(self) -> u64 {
        self as u64
    }
    fn as_i32(self) -> i32 {
        self as i32
    }
    fn as_i64(self) -> i64 {
        self as i64
    }
}

// IEEE bit classification, flush-to-zero, and ARM NaN propagation.
pub(crate) fn sign<F: Fp>() -> u64 {
    1u64 << (F::NB - 1)
}
pub(crate) fn exp_mask<F: Fp>() -> u64 {
    ((1u64 << F::EB) - 1) << F::MB
}
pub(crate) fn quiet_bit<F: Fp>() -> u64 {
    1u64 << (F::MB - 1)
}
pub(crate) fn min_normal<F: Fp>() -> u64 {
    1u64 << F::MB
}
pub(crate) fn magnitude<F: Fp>(bits: u64) -> u64 {
    bits & !sign::<F>()
}

pub(crate) fn is_nan_bits<F: Fp>(bits: u64) -> bool {
    magnitude::<F>(bits) > exp_mask::<F>()
}
pub(crate) fn is_inf_bits<F: Fp>(bits: u64) -> bool {
    magnitude::<F>(bits) == exp_mask::<F>()
}
pub(crate) fn is_zero_bits<F: Fp>(bits: u64) -> bool {
    magnitude::<F>(bits) == 0
}
pub(crate) fn is_denormal<F: Fp>(bits: u64) -> bool {
    bits & exp_mask::<F>() == 0 && !is_zero_bits::<F>(bits)
}
pub(crate) fn is_snan<F: Fp>(bits: u64) -> bool {
    is_nan_bits::<F>(bits) && bits & quiet_bit::<F>() == 0
}
pub(crate) fn is_qnan<F: Fp>(bits: u64) -> bool {
    is_nan_bits::<F>(bits) && bits & quiet_bit::<F>() != 0
}
pub(crate) fn default_nan<F: Fp>() -> u64 {
    exp_mask::<F>() | quiet_bit::<F>()
}

pub(crate) fn flush<F: Fp>(value: F) -> F {
    let bits = value.bits();
    if is_denormal::<F>(bits) {
        F::pack(bits & sign::<F>())
    } else {
        value
    }
}

pub(crate) fn fz_s(cpu: &Cpu, value: f32) -> f32 {
    fz(cpu, value)
}
pub(crate) fn fz_d(cpu: &Cpu, value: f64) -> f64 {
    fz(cpu, value)
}

pub(crate) fn fz<F: Fp>(cpu: &Cpu, value: F) -> F {
    if cpu.fpcr & FPCR_FZ != 0 {
        flush(value)
    } else {
        value
    }
}

pub(crate) fn nan1<F: Fp>(fpcr: u64, value: F) -> F {
    let bits = value.bits();
    if fpcr & FPCR_DN == 0 && is_nan_bits::<F>(bits) {
        F::pack(bits | quiet_bit::<F>())
    } else {
        F::pack(default_nan::<F>())
    }
}

pub(crate) fn nan2<F: Fp>(fpcr: u64, a: F, b: F) -> F {
    let x = a.bits();
    let y = b.bits();
    if fpcr & FPCR_DN == 0 {
        if is_snan::<F>(x) {
            return F::pack(x | quiet_bit::<F>());
        }
        if is_snan::<F>(y) {
            return F::pack(y | quiet_bit::<F>());
        }
        if is_nan_bits::<F>(x) {
            return a;
        }
        if is_nan_bits::<F>(y) {
            return b;
        }
    }
    F::pack(default_nan::<F>())
}

pub(crate) fn nan3<F: Fp>(fpcr: u64, a: F, b: F, d: F) -> F {
    let x = a.bits();
    let y = b.bits();
    let z = d.bits();
    if fpcr & FPCR_DN == 0 {
        if is_snan::<F>(x) {
            return F::pack(x | quiet_bit::<F>());
        }
        if is_snan::<F>(y) {
            return F::pack(y | quiet_bit::<F>());
        }
        if is_snan::<F>(z) {
            return F::pack(z | quiet_bit::<F>());
        }
        if is_nan_bits::<F>(x) {
            return a;
        }
        if is_nan_bits::<F>(y) {
            return b;
        }
        if is_nan_bits::<F>(z) {
            return d;
        }
    }
    F::pack(default_nan::<F>())
}
