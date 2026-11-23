//! Reciprocal and reciprocal-square-root estimates.
//!
//! The tables and the bit formulas are the ones in `runtime/simd_fp.h`.

use crate::fp_class::{
    default_nan, exp_mask, flush, is_inf_bits, is_nan_bits, is_zero_bits, magnitude, min_normal,
    quiet_bit, sign,
};
use crate::fp_format::Fp;
use crate::simd::{FPCR_DN, FPCR_FZ, Vf32, Vf64};
use crate::state::Cpu;
use crate::tables::{RECIP, RSQRT};

fn estimate<F: Fp>(fpcr: u64, value: F, kind: Estimate) -> F {
    let bits = if fpcr & FPCR_FZ != 0 {
        flush(value)
    } else {
        value
    }
    .bits();
    F::pack(match kind {
        Estimate::Recpe => recpe_bits::<F>(fpcr, bits),
        Estimate::Rsqrte => rsqrte_bits::<F>(fpcr, bits),
        Estimate::Recpx => recpx_bits::<F>(fpcr, bits),
    })
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Estimate {
    Recpe,
    Rsqrte,
    Recpx,
}

/// Single-precision estimate on the original value, without a published CPU.
pub fn estimate_s_fpcr(fpcr: u64, value: f32, kind: Estimate) -> f32 {
    estimate(fpcr, value, kind)
}

/// Double-precision estimate on the original value, without a published CPU.
pub fn estimate_d_fpcr(fpcr: u64, value: f64, kind: Estimate) -> f64 {
    estimate(fpcr, value, kind)
}

fn recpe_bits<F: Fp>(fpcr: u64, bits: u64) -> u64 {
    let sign = bits & sign::<F>();
    if is_nan_bits::<F>(bits) {
        return if fpcr & FPCR_DN == 0 && is_nan_bits::<F>(bits) {
            bits | quiet_bit::<F>()
        } else {
            default_nan::<F>()
        };
    }
    if is_inf_bits::<F>(bits) {
        return sign;
    }
    if is_zero_bits::<F>(bits) {
        return sign | exp_mask::<F>();
    }
    let mag = magnitude::<F>(bits);
    if mag < (1u64 << (F::MB - 2)) {
        let rm = ((fpcr >> 22) & 3) as i32;
        let inf = rm == 0 || (rm == 1 && sign == 0) || (rm == 2 && sign != 0);
        return sign
            | if inf {
                exp_mask::<F>()
            } else {
                exp_mask::<F>() - 1
            };
    }
    let mut exp = (mag >> F::MB) as i64;
    let mut frac = mag & ((1u64 << F::MB) - 1);
    if fpcr & FPCR_FZ != 0 && exp >= (1i64 << F::EB) - 3 {
        return sign;
    }
    if exp == 0 {
        if frac >> (F::MB - 1) == 0 {
            exp = -1;
            frac = (frac << 2) & ((1u64 << F::MB) - 1);
        } else {
            frac = (frac << 1) & ((1u64 << F::MB) - 1);
        }
    }
    let scaled = 256 | (frac >> (F::MB - 8)) as usize;
    let mut re = (1i64 << F::EB) - 3 - exp;
    let est = u64::from(RECIP[scaled - 256]);
    let mut field = est << (F::MB - 8);
    if re == 0 {
        field = (field >> 1) | (1u64 << (F::MB - 1));
    } else if re == -1 {
        field = (field >> 2) | (1u64 << (F::MB - 2));
        re = 0;
    }
    sign | ((re as u64) << F::MB) | field
}

fn rsqrte_bits<F: Fp>(fpcr: u64, bits: u64) -> u64 {
    let sign = bits & sign::<F>();
    if is_nan_bits::<F>(bits) {
        return if fpcr & FPCR_DN == 0 {
            bits | quiet_bit::<F>()
        } else {
            default_nan::<F>()
        };
    }
    if is_zero_bits::<F>(bits) {
        return sign | exp_mask::<F>();
    }
    if sign != 0 {
        return default_nan::<F>();
    }
    if is_inf_bits::<F>(bits) {
        return 0;
    }
    let mut exp = (bits >> F::MB) as i64;
    let mut frac = bits & ((1u64 << F::MB) - 1);
    if exp == 0 {
        // Zero returned above. Normalize the positive subnormal in one step.
        let shift = frac.leading_zeros() - (64 - F::MB);
        exp = -i64::from(shift);
        frac = (frac << (shift + 1)) & ((1u64 << F::MB) - 1);
    }
    let scaled = if exp & 1 != 0 {
        128 | (frac >> (F::MB - 7)) as usize
    } else {
        256 | (frac >> (F::MB - 8)) as usize
    };
    let re = ((3 * ((1i64 << (F::EB - 1)) - 1) - 1) - exp) / 2;
    let est = u64::from(RSQRT[scaled - 128]);
    ((re as u64) << F::MB) | (est << (F::MB - 8))
}

fn recpx_bits<F: Fp>(fpcr: u64, bits: u64) -> u64 {
    let sign = bits & sign::<F>();
    if is_nan_bits::<F>(bits) {
        return if fpcr & FPCR_DN == 0 {
            bits | quiet_bit::<F>()
        } else {
            default_nan::<F>()
        };
    }
    if bits & exp_mask::<F>() == 0 {
        return sign | (exp_mask::<F>() - min_normal::<F>());
    }
    sign | (!bits & exp_mask::<F>())
}

/// `recpe_s`.
pub fn recpe_s(cpu: &Cpu, value: f32) -> f32 {
    estimate(cpu.fpcr, value, Estimate::Recpe)
}
/// `recpe_d`.
pub fn recpe_d(cpu: &Cpu, value: f64) -> f64 {
    estimate(cpu.fpcr, value, Estimate::Recpe)
}
/// `rsqrte_s`.
pub fn rsqrte_s(cpu: &Cpu, value: f32) -> f32 {
    estimate(cpu.fpcr, value, Estimate::Rsqrte)
}
/// `rsqrte_d`.
pub fn rsqrte_d(cpu: &Cpu, value: f64) -> f64 {
    estimate(cpu.fpcr, value, Estimate::Rsqrte)
}
/// `recpx_s`.
pub fn recpx_s(cpu: &Cpu, value: f32) -> f32 {
    estimate(cpu.fpcr, value, Estimate::Recpx)
}
/// `recpx_d`.
pub fn recpx_d(cpu: &Cpu, value: f64) -> f64 {
    estimate(cpu.fpcr, value, Estimate::Recpx)
}

/// `vrecpe_s`.
pub fn vrecpe_s(cpu: &Cpu, value: Vf32) -> Vf32 {
    Vf32::from_lanes(value.0.map(|lane| recpe_s(cpu, lane)))
}
/// `vrecpe_d`.
pub fn vrecpe_d(cpu: &Cpu, value: Vf64) -> Vf64 {
    Vf64::from_lanes([recpe_d(cpu, value.0[0]), recpe_d(cpu, value.0[1])])
}
/// `vrsqrte_s`.
pub fn vrsqrte_s(cpu: &Cpu, value: Vf32) -> Vf32 {
    Vf32::from_lanes(value.0.map(|lane| rsqrte_s(cpu, lane)))
}
/// `vrsqrte_d`.
pub fn vrsqrte_d(cpu: &Cpu, value: Vf64) -> Vf64 {
    Vf64::from_lanes([rsqrte_d(cpu, value.0[0]), rsqrte_d(cpu, value.0[1])])
}
