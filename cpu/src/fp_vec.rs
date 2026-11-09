//! Vector and register entry points over the scalar FP helpers.

use crate::fp_arith::{op_d, op_s};
use crate::fp_class::fz;
use crate::fp_format::Fp;
use crate::simd::{Fop, Vf32, Vf64, Vu32, Vu64};
use crate::state::{Cpu, reg_index};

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
