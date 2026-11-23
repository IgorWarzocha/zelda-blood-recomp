//! FP conversions, estimates, reductions, and unary vector operations.
use super::vector_fp::{binary, compare, neg};
use crate::bits::bits;
use cpu::{Cpu, Fop, Lop, lane_get, lane_set, lop};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Narrow { odd: bool },
    Widen,
    Round(i32),
    IntToFp,
    FpToInt(i32),
    Recip,
    Rsqrt,
    RecipExponent,
    Sqrt,
    IntegerEstimate(Lop),
    Abs,
    Neg,
    CompareZero(i32, bool),
    HalfAbs,
    HalfNeg,
    Pair(Fop),
    Reduce(Fop),
}

#[derive(Clone, Copy)]
pub(crate) struct Plan {
    pub kind: Kind,
    pub q: bool,
    pub scalar: bool,
    pub size: u32,
    pub unsigned: bool,
}

pub(crate) fn decode(w: u32) -> Option<Plan> {
    use Kind::*;
    let scalar = super::simd_scalar(w)?;
    let q = bits(w, 30, 1) != 0;
    let u = bits(w, 29, 1) != 0;
    let a = bits(w, 23, 1) != 0;
    let size = 2 + bits(w, 22, 1);
    let opc = bits(w, 12, 5);
    let kind = if w & 0x9fff_fc00 == 0x0ef8_f800 {
        if u { HalfNeg } else { HalfAbs }
    } else if w & 0x013e_0c00 == 0x0030_0800 {
        let op = match (opc, a) {
            (12, false) => Fop::Maxnm,
            (12, true) => Fop::Minnm,
            (13, false) if scalar => Fop::Add,
            (15, false) => Fop::Max,
            (15, true) => Fop::Min,
            _ => return None,
        };
        if !u {
            return None;
        }
        if scalar {
            Pair(op)
        } else if q && size == 2 {
            Reduce(op)
        } else {
            return None;
        }
    } else if w & 0x013e_0c00 == 0x0020_0800 {
        if matches!(opc, 22 | 23) {
            match (opc, a, scalar, u, size) {
                (22, false, _, true, 3) => Narrow { odd: true },
                (22, false, false, false, _) => Narrow { odd: false },
                (23, false, false, false, _) => Widen,
                _ => return None,
            }
        } else {
            if !scalar && size == 3 && !q {
                return None;
            }
            match (opc, a, u) {
                (12, true, false) => CompareZero(2, false),
                (12, true, true) => CompareZero(1, false),
                (13, true, false) => CompareZero(0, false),
                (13, true, true) => CompareZero(1, true),
                (14, true, false) => CompareZero(2, true),
                (15, true, false) if !scalar => Abs,
                (15, true, true) if !scalar => Neg,
                (24 | 25, _, _) if !scalar => Round(match (u, a, opc & 1) {
                    (false, false, 0) => 0,
                    (false, false, 1) => 2,
                    (false, true, 0) => 1,
                    (false, true, 1) => 3,
                    (true, false, 0) => 4,
                    (true, false, 1) => 5,
                    (true, true, 1) => 6,
                    _ => return None,
                }),
                (26, _, _) => FpToInt(i32::from(a)),
                (27, _, _) => FpToInt(2 + i32::from(a)),
                (28, false, _) => FpToInt(4),
                (28, true, _) if !scalar && size == 2 => {
                    IntegerEstimate(if u { Lop::Ursqrte } else { Lop::Urecpe })
                }
                (29, false, _) => IntToFp,
                (29, true, false) => Recip,
                (29, true, true) => Rsqrt,
                (31, true, true) if !scalar => Sqrt,
                (31, true, false) if scalar => RecipExponent,
                _ => return None,
            }
        }
    } else {
        return None;
    };
    Some(Plan {
        kind,
        q,
        scalar,
        size,
        unsigned: u,
    })
}

pub(super) fn execute(c: &mut Cpu, w: u32, p: Plan) {
    use Kind::*;
    let d = bits(w, 0, 5) as usize;
    let n = bits(w, 5, 5) as usize;
    match p.kind {
        Narrow { .. } if p.scalar => {
            c.fp_set_s(d, cpu::simd_d2s_odd(c, c.vsf64(n)));
            return;
        }
        Narrow { odd } => {
            cpu::sv_fcvtn(
                c,
                (p.size - 2) as i32,
                i32::from(p.q),
                odd,
                d as i32,
                n as i32,
            );
            return;
        }
        Widen => {
            cpu::sv_fcvtl(c, (p.size - 2) as i32, i32::from(p.q), d as i32, n as i32);
            return;
        }
        Reduce(op) => {
            cpu::sv_fred_s(c, op, d as i32, n as i32);
            return;
        }
        Pair(op) => {
            if p.size == 2 {
                let values = cpu::Vf32::from_u128(c.v[n]).0;
                c.fp_set_s(d, cpu::pair_s(c, op, values[0], values[1]));
            } else {
                let values = cpu::Vf64::from_u128(c.v[n]).0;
                c.fp_set_d(d, cpu::pair_d(c, op, values[0], values[1]));
            }
            return;
        }
        _ => {}
    }
    let size = if matches!(p.kind, HalfAbs | HalfNeg) {
        1
    } else {
        p.size
    };
    let lanes = if p.scalar {
        1
    } else {
        (8 << u32::from(p.q)) >> size
    };
    let mut result = 0;
    for i in 0..lanes {
        let x = lane_get(c.v[n], size, i);
        let fp32 = f32::from_bits(x as u32);
        let fp64 = f64::from_bits(x);
        let value = match p.kind {
            Abs | HalfAbs => x & !(1 << ((8 << size) - 1)),
            Neg | HalfNeg => neg(size, x),
            CompareZero(op, swap) => {
                if swap {
                    compare(c, size, op, 0, x)
                } else {
                    compare(c, size, op, x, 0)
                }
            }
            Sqrt => binary(c, size, Fop::Sqrt, x, x, 0),
            IntegerEstimate(op) => lop(op as i32, size, x, 0, 0),
            Round(rm) => {
                if size == 2 {
                    cpu::frint_s(c, fp32, rm).to_bits().into()
                } else {
                    cpu::frint_d(c, fp64, rm).to_bits()
                }
            }
            IntToFp => {
                if size == 2 {
                    cpu::fromint_s(c, x, 32, p.unsigned, 0).to_bits().into()
                } else {
                    cpu::fromint_d(c, x, 64, p.unsigned, 0).to_bits()
                }
            }
            FpToInt(rm) => {
                if size == 2 {
                    cpu::toint_s(c, fp32, rm, 0, 32, p.unsigned)
                } else {
                    cpu::toint_d(c, fp64, rm, 0, 64, p.unsigned)
                }
            }
            Recip => {
                if size == 2 {
                    cpu::recpe_s(c, fp32).to_bits().into()
                } else {
                    cpu::recpe_d(c, fp64).to_bits()
                }
            }
            Rsqrt => {
                if size == 2 {
                    cpu::rsqrte_s(c, fp32).to_bits().into()
                } else {
                    cpu::rsqrte_d(c, fp64).to_bits()
                }
            }
            RecipExponent => {
                if size == 2 {
                    cpu::recpx_s(c, fp32).to_bits().into()
                } else {
                    cpu::recpx_d(c, fp64).to_bits()
                }
            }
            _ => unreachable!(),
        };
        lane_set(&mut result, size, i, value);
    }
    c.v[d] = result;
}
