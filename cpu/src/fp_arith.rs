//! Scalar FP arithmetic, including directed rounding and flush-to-zero.
//!
//! Round-to-nearest uses Rust floats. Any other mode switches the x86
//! rounding control for that operation and restores it. On a non-x86 host,
//! directed rounding stays round-to-nearest.

use std::hint::black_box;

use crate::fp_format::{
    Fp, default_nan, flush, fz, is_inf_bits, is_nan_bits, is_qnan, is_zero_bits, magnitude,
    min_normal, nan1, nan2, nan3, sign,
};
use crate::simd::{FPCR_FZ, FPCR_RM, Vf32, Vf64, Vu32, Vu64, fpcr_rmode};
use crate::state::{Cpu, reg_index};

/// Scalar FP / AdvSIMD arithmetic kind. Discriminants match `FOP_*` in source order.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fop {
    Add = 0,
    Sub = 1,
    Mul = 2,
    Mulx = 3,
    Nmul = 4,
    Div = 5,
    Abd = 6,
    Sqrt = 7,
    Madd = 8,
    Recps = 9,
    Rsqrts = 10,
    Max = 11,
    Min = 12,
    Maxnm = 13,
    Minnm = 14,
}

fn rsqrts<F: Fp>(a: F, b: F) -> F {
    let threshold = F::pack(min_normal::<F>() << 1);
    if a.abs() >= threshold {
        return a.mul(F::half()).madd(b, F::three_halves());
    }
    if b.abs() >= threshold {
        return a.madd(b.mul(F::half()), F::three_halves());
    }
    a.madd(b, F::three()).mul(F::half())
}

fn fcalc<F: Fp>(op: Fop, a: F, b: F, d: F) -> F {
    match op {
        Fop::Add => a.add(b),
        Fop::Sub => a.sub(b),
        Fop::Mul | Fop::Mulx => a.mul(b),
        Fop::Nmul => a.mul(b).neg(),
        Fop::Div => a.div(b),
        Fop::Abd => a.sub(b).abs(),
        Fop::Sqrt => a.sqrt(),
        Fop::Madd => b.madd(d, a),
        Fop::Recps => a.madd(b, F::two()),
        Fop::Rsqrts => a.madd(b, F::three()).mul(F::half()),
        _ => a,
    }
}

fn bad<F: Fp>(op: Fop, result: F) -> bool {
    if op == Fop::Rsqrts {
        result.is_nan() || result.abs().is_infinite()
    } else {
        result.is_nan()
    }
}

fn fix<F: Fp>(fpcr: u64, op: Fop, a: F, b: F, d: F) -> F {
    let x = a.bits();
    let y = b.bits();
    let z = d.bits();
    let nan = is_nan_bits::<F>(x) || is_nan_bits::<F>(y);
    match op {
        Fop::Sqrt => nan1(fpcr, a),
        Fop::Madd => {
            if is_nan_bits::<F>(x) || is_nan_bits::<F>(y) || is_nan_bits::<F>(z) {
                let invalid_product = (is_inf_bits::<F>(y) && is_zero_bits::<F>(z))
                    || (is_zero_bits::<F>(y) && is_inf_bits::<F>(z));
                if is_qnan::<F>(x) && invalid_product {
                    F::pack(default_nan::<F>())
                } else {
                    nan3(fpcr, a, b, d)
                }
            } else {
                F::pack(default_nan::<F>())
            }
        }
        Fop::Mulx if !nan => F::pack(((x ^ y) & sign::<F>()) | F::two().bits()),
        Fop::Recps if !nan => F::two(),
        Fop::Rsqrts if !nan => {
            let cancelled = (is_inf_bits::<F>(x) && is_zero_bits::<F>(y))
                || (is_zero_bits::<F>(x) && is_inf_bits::<F>(y));
            if cancelled {
                F::three_halves()
            } else {
                rsqrts(a, b)
            }
        }
        Fop::Nmul => nan2(fpcr, a, b).neg(),
        Fop::Abd => {
            let quieted = nan2(fpcr, a, b);
            F::pack(quieted.bits() & !sign::<F>())
        }
        _ => nan2(fpcr, a, b),
    }
}

fn is_minmax(op: Fop) -> bool {
    matches!(op, Fop::Max | Fop::Min | Fop::Maxnm | Fop::Minnm)
}

fn minmax<F: Fp>(fpcr: u64, op: Fop, a: F, b: F) -> F {
    let x = a.bits();
    let y = b.bits();
    if is_nan_bits::<F>(x) || is_nan_bits::<F>(y) {
        if matches!(op, Fop::Maxnm | Fop::Minnm) {
            if is_qnan::<F>(x) && !is_nan_bits::<F>(y) {
                return b;
            }
            if is_qnan::<F>(y) && !is_nan_bits::<F>(x) {
                return a;
            }
        }
        return nan2(fpcr, a, b);
    }
    if matches!(op, Fop::Max | Fop::Maxnm) {
        if a == b {
            F::pack(x & y)
        } else if a > b {
            a
        } else {
            b
        }
    } else if a == b {
        F::pack(x | y)
    } else if a < b {
        a
    } else {
        b
    }
}

fn rc_bits(rmode: u32) -> u32 {
    match rmode & 3 {
        0 => 0,
        1 => 0x4000,
        2 => 0x2000,
        _ => 0x6000,
    }
}

pub(crate) fn read_mxcsr() -> u32 {
    #[cfg(target_arch = "x86_64")]
    {
        let mut value = 0u32;
        unsafe {
            core::arch::asm!(
                "stmxcsr [{ptr}]",
                ptr = in(reg) std::ptr::addr_of_mut!(value),
                options(nostack, preserves_flags),
            );
        }
        value
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        0
    }
}

fn write_mxcsr(value: u32) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!(
            "ldmxcsr [{ptr}]",
            ptr = in(reg) std::ptr::addr_of!(value),
            options(nostack, preserves_flags),
        );
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = value;
    }
}

pub(crate) fn with_rounding<R>(rmode: u32, body: impl FnOnce() -> R) -> R {
    #[cfg(target_arch = "x86_64")]
    {
        const MASK: u32 = 0x6000;
        struct Guard(u32);
        impl Drop for Guard {
            fn drop(&mut self) {
                let current = read_mxcsr();
                let restored = (current & !MASK) | (self.0 & MASK);
                if restored != current {
                    write_mxcsr(restored);
                }
            }
        }
        let old = read_mxcsr();
        let next = (old & !MASK) | rc_bits(rmode);
        if next != old {
            write_mxcsr(next);
        }
        let _guard = Guard(old);
        body()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = rmode;
        body()
    }
}

fn round_eval<F: Fp>(rmode: u32, op: Fop, a: F, b: F, d: F, careful_rsqrts: bool) -> F {
    let eval = |a: F, b: F, d: F| {
        if careful_rsqrts && op == Fop::Rsqrts {
            rsqrts(a, b)
        } else {
            fcalc(op, a, b, d)
        }
    };
    if rmode == 0 {
        eval(a, b, d)
    } else {
        with_rounding(rmode, || eval(black_box(a), black_box(b), black_box(d)))
    }
}

fn flush_tiny<F: Fp>(op: Fop, a: F, b: F, d: F, result: F) -> F {
    let bits = result.bits();
    let mag = magnitude::<F>(bits);
    let minn = min_normal::<F>();
    if mag == 0 || mag > minn {
        return result;
    }
    if mag < minn {
        return F::pack(bits & sign::<F>());
    }
    let toward_zero = round_eval(3, op, a, b, d, false);
    if magnitude::<F>(toward_zero.bits()) < minn {
        F::pack(bits & sign::<F>())
    } else {
        result
    }
}

fn slow<F: Fp>(fpcr: u64, op: Fop, mut a: F, mut b: F, mut d: F) -> F {
    if fpcr & FPCR_FZ != 0 {
        a = flush(a);
        b = flush(b);
        d = flush(d);
    }
    if is_minmax(op) {
        return minmax(fpcr, op, a, b);
    }
    let rmode = fpcr_rmode(fpcr);
    let mut result = round_eval(rmode, op, a, b, d, true);
    if bad(op, result) {
        result = if rmode == 0 {
            fix(fpcr, op, a, b, d)
        } else {
            with_rounding(rmode, || {
                fix(fpcr, op, black_box(a), black_box(b), black_box(d))
            })
        };
    }
    if fpcr & FPCR_FZ != 0 {
        result = flush_tiny(op, a, b, d, result);
    }
    result
}

fn op_f<F: Fp>(fpcr: u64, op: Fop, a: F, b: F, d: F) -> F {
    if fpcr & (FPCR_RM | FPCR_FZ) != 0 {
        return slow(fpcr, op, a, b, d);
    }
    if is_minmax(op) {
        return minmax(fpcr, op, a, b);
    }
    let result = fcalc(op, a, b, d);
    if bad(op, result) {
        fix(fpcr, op, a, b, d)
    } else {
        result
    }
}

/// `op_s`. `a` is the addend for [`Fop::Madd`]. RECPS and RSQRTS expect `a` already negated.
pub fn op_s(cpu: &Cpu, op: Fop, a: f32, b: f32, d: f32) -> f32 {
    op_f(cpu.fpcr, op, a, b, d)
}
/// `op_d`.
pub fn op_d(cpu: &Cpu, op: Fop, a: f64, b: f64, d: f64) -> f64 {
    op_f(cpu.fpcr, op, a, b, d)
}

/// Value-only arithmetic entry for a native core whose Cpu state is in SSA.
pub fn op_s_fpcr(fpcr: u64, op: Fop, a: f32, b: f32, d: f32) -> f32 {
    op_f(fpcr, op, a, b, d)
}

/// Double-precision value-only arithmetic.
pub fn op_d_fpcr(fpcr: u64, op: Fop, a: f64, b: f64, d: f64) -> f64 {
    op_f(fpcr, op, a, b, d)
}

// Vector and register entry points over the scalar FP helpers.
pub fn vop_s(cpu: &Cpu, op: Fop, a: Vf32, b: Vf32, d: Vf32) -> Vf32 {
    Vf32::from_lanes(std::array::from_fn(|i| {
        op_s(cpu, op, a.0[i], b.0[i], d.0[i])
    }))
}

/// `vop_d`.
pub fn vop_d(cpu: &Cpu, op: Fop, a: Vf64, b: Vf64, d: Vf64) -> Vf64 {
    Vf64::from_lanes([
        op_d(cpu, op, a.0[0], b.0[0], d.0[0]),
        op_d(cpu, op, a.0[1], b.0[1], d.0[1]),
    ])
}

/// `fp_op_s`. The result replaces register `d`.
pub fn fp_op_s(cpu: &mut Cpu, op: Fop, d: i32, n: i32, m: i32) {
    let result = op_s(
        cpu,
        op,
        cpu.vsf32(reg_index(n)),
        cpu.vsf32(reg_index(m)),
        0.0,
    );
    cpu.fp_set_s(reg_index(d), result);
}

/// `fp_op_d`.
pub fn fp_op_d(cpu: &mut Cpu, op: Fop, d: i32, n: i32, m: i32) {
    let result = op_d(
        cpu,
        op,
        cpu.vsf64(reg_index(n)),
        cpu.vsf64(reg_index(m)),
        0.0,
    );
    cpu.fp_set_d(reg_index(d), result);
}

/// `fp_fma_s`. `neg_a` negates the addend and `neg_n` negates the first factor.
pub fn fp_fma_s(cpu: &mut Cpu, neg_a: bool, neg_n: bool, d: i32, n: i32, m: i32, a: i32) {
    let mut addend = cpu.vsf32(reg_index(a));
    let mut factor = cpu.vsf32(reg_index(n));
    if neg_a {
        addend = addend.neg();
    }
    if neg_n {
        factor = factor.neg();
    }
    let result = op_s(cpu, Fop::Madd, addend, factor, cpu.vsf32(reg_index(m)));
    cpu.fp_set_s(reg_index(d), result);
}

/// `fp_fma_d`.
pub fn fp_fma_d(cpu: &mut Cpu, neg_a: bool, neg_n: bool, d: i32, n: i32, m: i32, a: i32) {
    let mut addend = cpu.vsf64(reg_index(a));
    let mut factor = cpu.vsf64(reg_index(n));
    if neg_a {
        addend = addend.neg();
    }
    if neg_n {
        factor = factor.neg();
    }
    let result = op_d(cpu, Fop::Madd, addend, factor, cpu.vsf64(reg_index(m)));
    cpu.fp_set_d(reg_index(d), result);
}

/// `cmp_s`. NZCV for FCMP: equal `Z|C`, less `N`, greater `C`, unordered `C|V`.
pub fn cmp_s(cpu: &Cpu, a: f32, b: f32) -> u64 {
    cmp_f(cpu, a, b)
}
/// `cmp_d`.
pub fn cmp_d(cpu: &Cpu, a: f64, b: f64) -> u64 {
    cmp_f(cpu, a, b)
}

fn cmp_f<F: Fp>(cpu: &Cpu, a: F, b: F) -> u64 {
    let a = fz(cpu, a);
    let b = fz(cpu, b);
    if a == b {
        0x6000_0000
    } else if a < b {
        0x8000_0000
    } else if a > b {
        0x2000_0000
    } else {
        0x3000_0000
    }
}

fn cmp_lane<F: Fp>(op: i32, mut a: F, mut b: F) -> u64 {
    if op >= 3 {
        a = a.abs();
        b = b.abs();
    }
    let hold = match op {
        0 => a == b,
        1 | 3 => a >= b,
        _ => a > b,
    };
    if hold { F::LANE_ONES } else { 0 }
}

/// `vcmp_s`. `op` 0 eq, 1 ge, 2 gt, 3 abs-ge, 4 abs-gt. True lanes are all-ones.
pub fn vcmp_s(cpu: &Cpu, op: i32, a: Vf32, b: Vf32) -> Vu32 {
    let a = Vf32::from_lanes(a.0.map(|lane| fz(cpu, lane)));
    let b = Vf32::from_lanes(b.0.map(|lane| fz(cpu, lane)));
    Vu32::from_lanes(std::array::from_fn(|i| cmp_lane(op, a.0[i], b.0[i]) as u32))
}

/// `vcmp_d`.
pub fn vcmp_d(cpu: &Cpu, op: i32, a: Vf64, b: Vf64) -> Vu64 {
    let a = Vf64::from_lanes([fz(cpu, a.0[0]), fz(cpu, a.0[1])]);
    let b = Vf64::from_lanes([fz(cpu, b.0[0]), fz(cpu, b.0[1])]);
    Vu64::from_lanes([cmp_lane(op, a.0[0], b.0[0]), cmp_lane(op, a.0[1], b.0[1])])
}

pub fn vneg_s(value: Vf32) -> Vf32 {
    Vf32::from_lanes(value.0.map(|lane| lane.neg()))
}
/// `vneg_d`.
pub fn vneg_d(value: Vf64) -> Vf64 {
    Vf64::from_lanes([value.0[0].neg(), value.0[1].neg()])
}

/// `vsplat_s`. `q == false` clears the upper two lanes.
pub fn vsplat_s(value: Vf32, index: usize, q: bool) -> Vf32 {
    let lane = value.0[index & 3];
    if q {
        Vf32::from_lanes([lane, lane, lane, lane])
    } else {
        Vf32::from_lanes([lane, lane, 0.0, 0.0])
    }
}

/// `vsplat_d`. Both lanes receive the selected value.
pub fn vsplat_d(value: Vf64, index: usize) -> Vf64 {
    let lane = value.0[index & 1];
    Vf64::from_lanes([lane, lane])
}

/// `sv_fred_s`. Pairwise reduction of four single lanes into the low word of `d`.
pub fn sv_fred_s(cpu: &mut Cpu, op: Fop, d: i32, n: i32) {
    let value = Vf32::from_u128(cpu.vreg(n));
    let low = op_s(cpu, op, value.0[0], value.0[1], 0.0);
    let high = op_s(cpu, op, value.0[2], value.0[3], 0.0);
    cpu.fp_set_s(reg_index(d), op_s(cpu, op, low, high, 0.0));
}

/// `pair_s`.
pub fn pair_s(cpu: &Cpu, op: Fop, a: f32, b: f32) -> f32 {
    op_s(cpu, op, a, b, 0.0)
}
/// `pair_d`.
pub fn pair_d(cpu: &Cpu, op: Fop, a: f64, b: f64) -> f64 {
    op_d(cpu, op, a, b, 0.0)
}
