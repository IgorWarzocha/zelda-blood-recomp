//! Floating-point rounding to integral and integer conversions.

use std::hint::black_box;

use crate::fp_arith::with_rounding;
use crate::fp_format::{Fp, fz, nan1};
use crate::simd::{Vf32, Vf64, Vu32, Vu64, fpcr_rmode};
use crate::state::Cpu;

fn rnd<F: Fp>(value: F, rm: i32) -> F {
    match rm {
        0 => value.ties_even(),
        1 => value.ceil(),
        2 => value.floor(),
        3 => value.trunc(),
        _ => value.away(),
    }
}

fn frint_f<F: Fp>(cpu: &Cpu, value: F, mut rm: i32) -> F {
    let value = fz(cpu, value);
    if rm >= 5 {
        rm = fpcr_rmode(cpu.fpcr) as i32;
    }
    let rounded = rnd(value, rm);
    if rounded.is_nan() {
        nan1(cpu.fpcr, value)
    } else {
        rounded
    }
}

/// `frint_s`. `rm` 0 nearest, 1 +inf, 2 -inf, 3 zero, 4 away, 5 and 6 use FPCR.
pub fn frint_s(cpu: &Cpu, value: f32, rm: i32) -> f32 {
    frint_f(cpu, value, rm)
}
/// `frint_d`.
pub fn frint_d(cpu: &Cpu, value: f64, mut rm: i32) -> f64 {
    let value = fz(cpu, value);
    if rm >= 5 {
        rm = fpcr_rmode(cpu.fpcr) as i32;
    }
    let rounded = blood_ffi::cpu_fp::round_d(value, rm);
    if rounded.is_nan() {
        nan1(cpu.fpcr, value)
    } else {
        rounded
    }
}

/// `vfrint_s`.
pub fn vfrint_s(cpu: &Cpu, value: Vf32, rm: i32) -> Vf32 {
    Vf32::from_lanes(value.0.map(|lane| frint_s(cpu, lane, rm)))
}

/// `vfrint_d`.
pub fn vfrint_d(cpu: &Cpu, value: Vf64, rm: i32) -> Vf64 {
    Vf64::from_lanes([frint_d(cpu, value.0[0], rm), frint_d(cpu, value.0[1], rm)])
}

fn toint_f<F: Fp>(cpu: &Cpu, mut value: F, rm: i32, fbits: u32, ib: i32, uns: bool) -> u64 {
    value = fz(cpu, value);
    if fbits != 0 {
        value = value.mul(F::from_u64(1u64 << (fbits - 1))).mul(F::two());
    }
    let rounded = rnd(value, rm);
    if rounded.is_nan() {
        return 0;
    }
    if uns {
        if rounded <= F::zero() {
            return 0;
        }
        if ib == 32 {
            return if rounded >= F::from_f64(4294967296.0) {
                0xffff_ffff
            } else {
                u64::from(rounded.as_u32())
            };
        }
        return if rounded >= F::from_f64(18446744073709551616.0) {
            u64::MAX
        } else {
            rounded.as_u64()
        };
    }
    if ib == 32 {
        if rounded >= F::from_f64(2147483648.0) {
            0x7fff_ffff
        } else if rounded < F::from_f64(-2147483648.0) {
            0x8000_0000
        } else {
            u64::from(rounded.as_i32() as u32)
        }
    } else if rounded >= F::from_f64(9223372036854775808.0) {
        0x7fff_ffff_ffff_ffff
    } else if rounded < F::from_f64(-9223372036854775808.0) {
        0x8000_0000_0000_0000
    } else {
        rounded.as_i64() as u64
    }
}

/// `toint_s`. Saturating FP-to-integer. NaN becomes 0. `fbits` is the fixed-point scale.
pub fn toint_s(cpu: &Cpu, value: f32, rm: i32, fbits: u32, ib: i32, uns: bool) -> u64 {
    toint_f(cpu, value, rm, fbits, ib, uns)
}
/// `toint_d`.
pub fn toint_d(cpu: &Cpu, value: f64, rm: i32, fbits: u32, ib: i32, uns: bool) -> u64 {
    toint_f(cpu, value, rm, fbits, ib, uns)
}

fn cast_int<F: Fp>(value: u64, ib: i32, uns: bool) -> F {
    let value = black_box(value);
    if uns {
        if ib == 32 {
            F::from_u32(value as u32)
        } else {
            F::from_u64(value)
        }
    } else if ib == 32 {
        F::from_i32(value as u32 as i32)
    } else {
        F::from_i64(value as i64)
    }
}

fn fromint_f<F: Fp>(fpcr: u64, value: u64, ib: i32, uns: bool, fbits: u32) -> F {
    let mut result: F = if fpcr_rmode(fpcr) != 0 {
        with_rounding(fpcr_rmode(fpcr), || cast_int(value, ib, uns))
    } else {
        cast_int(value, ib, uns)
    };
    if fbits != 0 {
        let scale = F::from_u64(1u64 << (fbits - 1));
        result = result.div(scale).div(F::two());
    }
    result
}

/// `fromint_s`. The integer cast uses FPCR rounding. The fixed-point divide stays round-to-nearest.
pub fn fromint_s(cpu: &Cpu, value: u64, ib: i32, uns: bool, fbits: u32) -> f32 {
    fromint_f(cpu.fpcr, value, ib, uns, fbits)
}
/// `fromint_d`.
pub fn fromint_d(cpu: &Cpu, value: u64, ib: i32, uns: bool, fbits: u32) -> f64 {
    fromint_f(cpu.fpcr, value, ib, uns, fbits)
}

/// Value-only signed/unsigned integer cast for a native SSA slow arm.
pub fn fromint_s_fpcr(fpcr: u64, value: u64, ib: i32, uns: bool, fbits: u32) -> f32 {
    fromint_f(fpcr, value, ib, uns, fbits)
}

/// Value-only double-precision integer cast.
pub fn fromint_d_fpcr(fpcr: u64, value: u64, ib: i32, uns: bool, fbits: u32) -> f64 {
    fromint_f(fpcr, value, ib, uns, fbits)
}

/// `vtoint_s`. Results are 32 bits wide.
pub fn vtoint_s(cpu: &Cpu, value: Vf32, rm: i32, fbits: u32, uns: bool) -> Vu32 {
    Vu32::from_lanes(std::array::from_fn(|i| {
        toint_s(cpu, value.0[i], rm, fbits, 32, uns) as u32
    }))
}

/// `vtoint_d`.
pub fn vtoint_d(cpu: &Cpu, value: Vf64, rm: i32, fbits: u32, uns: bool) -> Vu64 {
    Vu64::from_lanes([
        toint_d(cpu, value.0[0], rm, fbits, 64, uns),
        toint_d(cpu, value.0[1], rm, fbits, 64, uns),
    ])
}

/// `vfromint_s`.
pub fn vfromint_s(cpu: &Cpu, value: Vu32, fbits: u32, uns: bool) -> Vf32 {
    Vf32::from_lanes(std::array::from_fn(|i| {
        fromint_s(cpu, u64::from(value.0[i]), 32, uns, fbits)
    }))
}

/// `vfromint_d`.
pub fn vfromint_d(cpu: &Cpu, value: Vu64, fbits: u32, uns: bool) -> Vf64 {
    Vf64::from_lanes([
        fromint_d(cpu, value.0[0], 64, uns, fbits),
        fromint_d(cpu, value.0[1], 64, uns, fbits),
    ])
}
