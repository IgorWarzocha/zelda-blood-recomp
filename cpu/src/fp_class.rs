//! Classification, flush-to-zero, and ARM NaN propagation.

use crate::simd::{FPCR_DN, FPCR_FZ};
use crate::state::Cpu;

use crate::fp_format::Fp;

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

pub(crate) fn nan1<F: Fp>(cpu: &Cpu, value: F) -> F {
    let bits = value.bits();
    if cpu.fpcr & FPCR_DN == 0 && is_nan_bits::<F>(bits) {
        F::pack(bits | quiet_bit::<F>())
    } else {
        F::pack(default_nan::<F>())
    }
}

pub(crate) fn nan2<F: Fp>(cpu: &Cpu, a: F, b: F) -> F {
    let x = a.bits();
    let y = b.bits();
    if cpu.fpcr & FPCR_DN == 0 {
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

pub(crate) fn nan3<F: Fp>(cpu: &Cpu, a: F, b: F, d: F) -> F {
    let x = a.bits();
    let y = b.bits();
    let z = d.bits();
    if cpu.fpcr & FPCR_DN == 0 {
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
