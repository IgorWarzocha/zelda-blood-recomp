//! Scalar and vector FP helpers from `runtime/simd_fp.h`.
//!
//! Round-to-nearest uses Rust `f32` / `f64`. Any other `FPCR.RMode` changes
//! the x86 rounding control for that one operation and restores it. Flush-to-zero
//! is done on the values, so it does not depend on MXCSR denormal flags.
//! Cumulative FPSR bits are not updated. The header does not model them either.
//! On a non-x86 host, directed rounding falls back to round-to-nearest.

use std::hint::black_box;

use crate::simd::{fpcr_rmode, simd_directed, Fop, Vf32, Vf64, Vu32, Vu64, FPCR_DN, FPCR_FZ};
use crate::state::{reg_index, Cpu};
use crate::tables::{RECIP, RSQRT};

trait Fp: Copy + PartialEq + PartialOrd {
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

fn sign<F: Fp>() -> u64 {
    1u64 << (F::NB - 1)
}
fn exp_mask<F: Fp>() -> u64 {
    ((1u64 << F::EB) - 1) << F::MB
}
fn quiet_bit<F: Fp>() -> u64 {
    1u64 << (F::MB - 1)
}
fn min_normal<F: Fp>() -> u64 {
    1u64 << F::MB
}
fn magnitude<F: Fp>(bits: u64) -> u64 {
    bits & !sign::<F>()
}

fn is_nan_bits<F: Fp>(bits: u64) -> bool {
    magnitude::<F>(bits) > exp_mask::<F>()
}
fn is_inf_bits<F: Fp>(bits: u64) -> bool {
    magnitude::<F>(bits) == exp_mask::<F>()
}
fn is_zero_bits<F: Fp>(bits: u64) -> bool {
    magnitude::<F>(bits) == 0
}
fn is_denormal<F: Fp>(bits: u64) -> bool {
    bits & exp_mask::<F>() == 0 && !is_zero_bits::<F>(bits)
}
fn is_snan<F: Fp>(bits: u64) -> bool {
    is_nan_bits::<F>(bits) && bits & quiet_bit::<F>() == 0
}
fn is_qnan<F: Fp>(bits: u64) -> bool {
    is_nan_bits::<F>(bits) && bits & quiet_bit::<F>() != 0
}
fn default_nan<F: Fp>() -> u64 {
    exp_mask::<F>() | quiet_bit::<F>()
}

fn flush<F: Fp>(value: F) -> F {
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

fn fz<F: Fp>(cpu: &Cpu, value: F) -> F {
    if cpu.fpcr & FPCR_FZ != 0 {
        flush(value)
    } else {
        value
    }
}

fn nan1<F: Fp>(cpu: &Cpu, value: F) -> F {
    let bits = value.bits();
    if cpu.fpcr & FPCR_DN == 0 && is_nan_bits::<F>(bits) {
        F::pack(bits | quiet_bit::<F>())
    } else {
        F::pack(default_nan::<F>())
    }
}

fn nan2<F: Fp>(cpu: &Cpu, a: F, b: F) -> F {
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

fn nan3<F: Fp>(cpu: &Cpu, a: F, b: F, d: F) -> F {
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

/// `(3 + a*b) / 2` with the larger-magnitude factor halved first. `a` is already negated.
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

fn fix<F: Fp>(cpu: &Cpu, op: Fop, a: F, b: F, d: F) -> F {
    let x = a.bits();
    let y = b.bits();
    let z = d.bits();
    let nan = is_nan_bits::<F>(x) || is_nan_bits::<F>(y);
    match op {
        Fop::Sqrt => nan1(cpu, a),
        Fop::Madd => {
            if is_nan_bits::<F>(x) || is_nan_bits::<F>(y) || is_nan_bits::<F>(z) {
                let invalid_product = (is_inf_bits::<F>(y) && is_zero_bits::<F>(z))
                    || (is_zero_bits::<F>(y) && is_inf_bits::<F>(z));
                if is_qnan::<F>(x) && invalid_product {
                    F::pack(default_nan::<F>())
                } else {
                    nan3(cpu, a, b, d)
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
        Fop::Nmul => nan2(cpu, a, b).neg(),
        Fop::Abd => {
            let quieted = nan2(cpu, a, b);
            F::pack(quieted.bits() & !sign::<F>())
        }
        _ => nan2(cpu, a, b),
    }
}

fn is_minmax(op: Fop) -> bool {
    matches!(op, Fop::Max | Fop::Min | Fop::Maxnm | Fop::Minnm)
}

fn minmax<F: Fp>(cpu: &Cpu, op: Fop, a: F, b: F) -> F {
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
        return nan2(cpu, a, b);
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

fn slow<F: Fp>(cpu: &Cpu, op: Fop, mut a: F, mut b: F, mut d: F) -> F {
    if cpu.fpcr & FPCR_FZ != 0 {
        a = flush(a);
        b = flush(b);
        d = flush(d);
    }
    if is_minmax(op) {
        return minmax(cpu, op, a, b);
    }
    let rmode = fpcr_rmode(cpu.fpcr);
    let mut result = round_eval(rmode, op, a, b, d, true);
    if bad(op, result) {
        result = if rmode == 0 {
            fix(cpu, op, a, b, d)
        } else {
            with_rounding(rmode, || {
                fix(cpu, op, black_box(a), black_box(b), black_box(d))
            })
        };
    }
    if cpu.fpcr & FPCR_FZ != 0 {
        result = flush_tiny(op, a, b, d, result);
    }
    result
}

fn op_f<F: Fp>(cpu: &Cpu, op: Fop, a: F, b: F, d: F) -> F {
    if simd_directed(cpu) || cpu.fpcr & FPCR_FZ != 0 {
        return slow(cpu, op, a, b, d);
    }
    if is_minmax(op) {
        return minmax(cpu, op, a, b);
    }
    let result = fcalc(op, a, b, d);
    if bad(op, result) {
        fix(cpu, op, a, b, d)
    } else {
        result
    }
}

/// `op_s`. `a` is the addend for [`Fop::Madd`]. RECPS and RSQRTS expect `a` already negated.
pub fn op_s(cpu: &Cpu, op: Fop, a: f32, b: f32, d: f32) -> f32 {
    op_f(cpu, op, a, b, d)
}
/// `op_d`.
pub fn op_d(cpu: &Cpu, op: Fop, a: f64, b: f64, d: f64) -> f64 {
    op_f(cpu, op, a, b, d)
}

/// `vop_s`. Each lane uses [`op_s`].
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
    if hold {
        F::LANE_ONES
    } else {
        0
    }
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
        nan1(cpu, value)
    } else {
        rounded
    }
}

/// `frint_s`. `rm` 0 nearest, 1 +inf, 2 -inf, 3 zero, 4 away, 5 and 6 use FPCR.
pub fn frint_s(cpu: &Cpu, value: f32, rm: i32) -> f32 {
    frint_f(cpu, value, rm)
}
/// `frint_d`.
pub fn frint_d(cpu: &Cpu, value: f64, rm: i32) -> f64 {
    frint_f(cpu, value, rm)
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

fn fromint_f<F: Fp>(cpu: &Cpu, value: u64, ib: i32, uns: bool, fbits: u32) -> F {
    let mut result: F = if simd_directed(cpu) {
        with_rounding(fpcr_rmode(cpu.fpcr), || cast_int(value, ib, uns))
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
    fromint_f(cpu, value, ib, uns, fbits)
}
/// `fromint_d`.
pub fn fromint_d(cpu: &Cpu, value: u64, ib: i32, uns: bool, fbits: u32) -> f64 {
    fromint_f(cpu, value, ib, uns, fbits)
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

fn estimate<F: Fp>(cpu: &Cpu, value: F, kind: Estimate) -> F {
    let bits = fz(cpu, value).bits();
    F::pack(match kind {
        Estimate::Recpe => recpe_bits::<F>(cpu.fpcr, bits),
        Estimate::Rsqrte => rsqrte_bits::<F>(cpu.fpcr, bits),
        Estimate::Recpx => recpx_bits::<F>(cpu.fpcr, bits),
    })
}

enum Estimate {
    Recpe,
    Rsqrte,
    Recpx,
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
        while frac >> (F::MB - 1) == 0 {
            frac <<= 1;
            exp -= 1;
        }
        frac = (frac << 1) & ((1u64 << F::MB) - 1);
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
    estimate(cpu, value, Estimate::Recpe)
}
/// `recpe_d`.
pub fn recpe_d(cpu: &Cpu, value: f64) -> f64 {
    estimate(cpu, value, Estimate::Recpe)
}
/// `rsqrte_s`.
pub fn rsqrte_s(cpu: &Cpu, value: f32) -> f32 {
    estimate(cpu, value, Estimate::Rsqrte)
}
/// `rsqrte_d`.
pub fn rsqrte_d(cpu: &Cpu, value: f64) -> f64 {
    estimate(cpu, value, Estimate::Rsqrte)
}
/// `recpx_s`.
pub fn recpx_s(cpu: &Cpu, value: f32) -> f32 {
    estimate(cpu, value, Estimate::Recpx)
}
/// `recpx_d`.
pub fn recpx_d(cpu: &Cpu, value: f64) -> f64 {
    estimate(cpu, value, Estimate::Recpx)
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

/// `vneg_s`.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simd::FPCR_RM;

    #[test]
    fn compares_and_signed_zero() {
        let cpu = Cpu::new();
        assert_eq!(cmp_s(&cpu, 1.0, 1.0), 0x6000_0000);
        assert_eq!(cmp_s(&cpu, 1.0, 2.0), 0x8000_0000);
        assert_eq!(cmp_s(&cpu, 2.0, 1.0), 0x2000_0000);
        assert_eq!(cmp_s(&cpu, f32::NAN, 1.0), 0x3000_0000);
        assert_eq!(op_s(&cpu, Fop::Min, 0.0, -0.0, 0.0).to_bits(), 0x8000_0000);
        assert_eq!(op_s(&cpu, Fop::Max, 0.0, -0.0, 0.0).to_bits(), 0);
    }

    #[test]
    fn nan_quieting_default_nan_and_maxnm() {
        let mut cpu = Cpu::new();
        let signaling = f32::from_bits(0x7f80_0001);
        assert_eq!(
            op_s(&cpu, Fop::Add, signaling, 1.0, 0.0).to_bits(),
            0x7fc0_0001
        );
        cpu.fpcr = FPCR_DN;
        assert_eq!(
            op_s(&cpu, Fop::Add, signaling, 1.0, 0.0).to_bits(),
            0x7fc0_0000
        );
        cpu.fpcr = 0;
        assert_eq!(op_s(&cpu, Fop::Sqrt, -1.0, 0.0, 0.0).to_bits(), 0x7fc0_0000);
        let quiet = f32::from_bits(0x7fc0_0000);
        assert_eq!(op_s(&cpu, Fop::Maxnm, quiet, 2.0, 0.0), 2.0);
        assert!(op_s(&cpu, Fop::Max, quiet, 2.0, 0.0).is_nan());
    }

    #[test]
    fn flush_to_zero_makes_a_denormal_compare_equal() {
        let mut cpu = Cpu::new();
        let denormal = f32::from_bits(1);
        assert_eq!(cmp_s(&cpu, denormal, 0.0), 0x2000_0000);
        cpu.fpcr = FPCR_FZ;
        assert_eq!(cmp_s(&cpu, denormal, 0.0), 0x6000_0000);
    }

    #[test]
    fn estimates_of_one_and_two() {
        let cpu = Cpu::new();
        assert_eq!(recpe_s(&cpu, 1.0).to_bits(), 0x3f7f_8000);
        assert_eq!(recpe_s(&cpu, 2.0).to_bits(), 0x3eff_8000);
        assert_eq!(recpe_s(&cpu, -1.0).to_bits(), 0xbf7f_8000);
        assert_eq!(recpe_s(&cpu, 0.0).to_bits(), 0x7f80_0000);
        assert_eq!(rsqrte_s(&cpu, 1.0).to_bits(), 0x3f7f_8000);
        assert_eq!(rsqrte_s(&cpu, 2.0).to_bits(), 0x3f34_8000);
        assert_eq!(rsqrte_s(&cpu, -1.0).to_bits(), 0x7fc0_0000);
    }

    #[test]
    fn reduction_and_rounding() {
        let mut cpu = Cpu::new();
        cpu.set_vreg(1, Vf32::from_lanes([1.0, 5.0, 3.0, 4.0]).to_u128());
        sv_fred_s(&mut cpu, Fop::Max, 0, 1);
        assert_eq!(cpu.vsf32(0), 5.0);
        assert_eq!(frint_s(&cpu, 1.5, 0), 2.0);
        assert_eq!(frint_s(&cpu, 1.5, 3), 1.0);
        assert_eq!(toint_s(&cpu, -2.2, 3, 0, 32, false), (-2i32) as u32 as u64);
        assert_eq!(toint_s(&cpu, f32::NAN, 0, 0, 32, false), 0);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn directed_division_changes_and_restores_rounding() {
        let before = read_mxcsr();
        let mut cpu = Cpu::new();
        let nearest = op_s(&cpu, Fop::Div, 1.0, 3.0, 0.0);
        cpu.fpcr = 3 << 22;
        assert_eq!(cpu.fpcr & FPCR_RM, FPCR_RM);
        let toward_zero = op_s(&cpu, Fop::Div, 1.0, 3.0, 0.0);
        assert!(toward_zero > 0.0 && toward_zero < nearest);
        assert_eq!(read_mxcsr() & 0x6000, before & 0x6000);
        let nearest_u = fromint_d(&Cpu::new(), u64::MAX, 64, true, 0);
        cpu.fpcr = 3 << 22;
        let toward_zero_u = fromint_d(&cpu, u64::MAX, 64, true, 0);
        assert!(toward_zero_u < nearest_u);
        assert_eq!(read_mxcsr() & 0x6000, before & 0x6000);
    }
}
