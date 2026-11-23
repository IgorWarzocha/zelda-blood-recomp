//! Scalar FP operands and rounding are carried to the Rust CPU semantics.
use super::{gpr, put_gpr};
use crate::bits::bits;
use cpu::{self, Cond, Cpu, Fop};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Fma,
    Binary(Fop),
    Compare,
    CompareIf,
    Select,
    MoveImmediate,
    Move,
    Abs,
    Neg,
    Sqrt,
    Convert(u32),
    Round(i32),
    IntToFp(u32),
    FpToInt(u32, i32),
    MoveFromVector,
    MoveToVector,
}

pub(crate) fn decode(word: u32) -> Option<Kind> {
    use Kind::*;
    let sf = bits(word, 31, 1);
    let ty = bits(word, 22, 2);
    let op1 = bits(word, 23, 2);
    let op2 = bits(word, 19, 4);
    let op3 = bits(word, 10, 9);
    if bits(word, 29, 1) != 0 || sf != 0 && (op1 & 2 != 0 || op2 & 4 != 0 && op3 & 63 != 0) {
        return None;
    }
    if op1 & 2 != 0 {
        return (ty < 2).then_some(Fma);
    }
    let opc = bits(word, 16, 3);
    let rm = bits(word, 19, 2);
    if op2 & 4 == 0 {
        let scale = bits(word, 10, 6);
        if ty >= 2 || sf == 0 && scale < 32 {
            return None;
        }
        return match (rm, opc) {
            (0, 2 | 3) => Some(IntToFp(64 - scale)),
            (3, 0 | 1) => Some(FpToInt(64 - scale, 3)),
            _ => None,
        };
    }
    if op3 & 63 == 0 {
        if matches!(opc, 6 | 7) {
            return (ty == 2 && sf == 1 && rm == 1 || ty == sf && ty < 2 && rm == 0).then_some(
                if opc == 6 {
                    MoveFromVector
                } else {
                    MoveToVector
                },
            );
        }
        if ty >= 2 {
            return None;
        }
        return match opc {
            2 | 3 if rm == 0 => Some(IntToFp(0)),
            4 | 5 if rm == 0 => Some(FpToInt(0, 4)),
            0 | 1 => Some(FpToInt(0, rm as i32)),
            _ => None,
        };
    }
    if op3 & 31 == 16 {
        let opc = bits(word, 15, 6);
        if let 4 | 5 | 7 = opc {
            let to = match opc {
                4 => 0,
                5 => 1,
                _ => 3,
            };
            return (ty != 2 && to != ty).then_some(Convert(to));
        }
        if ty >= 2 {
            return None;
        }
        return Some(match opc {
            0 => Move,
            1 => Abs,
            2 => Neg,
            3 => Sqrt,
            8..=12 => Round((opc - 8) as i32),
            14 | 15 => Round((opc - 9) as i32),
            _ => return None,
        });
    }
    if ty >= 2 {
        return None;
    }
    if op3 & 15 == 8 {
        return (bits(word, 14, 2) == 0 && word & 7 == 0).then_some(Compare);
    }
    if op3 & 7 == 4 {
        return (bits(word, 5, 5) == 0).then_some(MoveImmediate);
    }
    match op3 & 3 {
        1 => Some(CompareIf),
        2 => Some(Binary(match bits(word, 12, 4) {
            0 => Fop::Mul,
            1 => Fop::Div,
            2 => Fop::Add,
            3 => Fop::Sub,
            4 => Fop::Max,
            5 => Fop::Min,
            6 => Fop::Maxnm,
            7 => Fop::Minnm,
            8 => Fop::Nmul,
            _ => return None,
        })),
        3 => Some(Select),
        _ => None,
    }
}

pub(super) fn execute(c: &mut Cpu, w: u32, kind: Kind) {
    use Kind::*;
    let d = bits(w, 0, 5) as usize;
    let n = bits(w, 5, 5) as usize;
    let m = bits(w, 16, 5) as usize;
    let ty = bits(w, 22, 2);
    let wide = bits(w, 31, 1) != 0;
    let fp64 = ty == 1;
    let fp_bits = if fp64 { 64 } else { 32 };
    let fp_mask = (1u128 << fp_bits) - 1;
    let sign = 1u128 << (fp_bits - 1);
    let cond = |c: &Cpu| {
        let cc = bits(w, 12, 4);
        let kind = [
            Cond::Eq,
            Cond::Ne,
            Cond::Cs,
            Cond::Cc,
            Cond::Mi,
            Cond::Pl,
            Cond::Vs,
            Cond::Vc,
            Cond::Hi,
            Cond::Ls,
            Cond::Ge,
            Cond::Lt,
            Cond::Gt,
            Cond::Le,
        ];
        kind.get(cc as usize).is_none_or(|&cc| c.cond(cc))
    };
    match kind {
        Fma => {
            let a = bits(w, 10, 5) as i32;
            let neg_a = bits(w, 21, 1) != 0;
            let neg_n = neg_a ^ (bits(w, 15, 1) != 0);
            let op = if fp64 { cpu::fp_fma_d } else { cpu::fp_fma_s };
            op(c, neg_a, neg_n, d as i32, n as i32, m as i32, a);
        }
        Binary(op) => binary(c, op, fp64, d, n, m),
        Sqrt => binary(c, Fop::Sqrt, fp64, d, n, n),
        Compare | CompareIf => {
            let zero = matches!(kind, Compare) && bits(w, 3, 1) != 0;
            c.nzcv = if matches!(kind, CompareIf) && !cond(c) {
                (w as u64 & 15) << 28
            } else if fp64 {
                cpu::cmp_d(c, c.vsf64(n), if zero { 0.0 } else { c.vsf64(m) })
            } else {
                cpu::cmp_s(c, c.vsf32(n), if zero { 0.0 } else { c.vsf32(m) })
            };
        }
        Select => c.v[d] = c.v[if cond(c) { n } else { m }] & fp_mask,
        MoveImmediate => c.v[d] = crate::simd::vfp_expand_imm(bits(w, 13, 8), fp_bits).into(),
        Move => c.v[d] = c.v[n] & fp_mask,
        Abs => c.v[d] = c.v[n] & (fp_mask ^ sign),
        Neg => c.v[d] = (c.v[n] & fp_mask) ^ sign,
        Convert(to) => match (ty, to) {
            (0, 1) => c.fp_set_d(d, cpu::simd_s2d(c, c.vsf32(n))),
            (1, 0) => c.fp_set_s(d, cpu::simd_d2s(c, c.vsf64(n))),
            (3, 0) => c.fp_set_s(d, cpu::simd_h2s(c, c.vs16(n))),
            (3, 1) => c.fp_set_d(d, cpu::simd_h2d(c, c.vs16(n))),
            (0, 3) => c.v[d] = cpu::simd_s2h(c, c.vsf32(n)).into(),
            (1, 3) => c.v[d] = cpu::simd_dd2h(c, c.vsf64(n)).into(),
            _ => unreachable!(),
        },
        Round(rm) => {
            if fp64 {
                c.fp_set_d(d, cpu::frint_d(c, c.vsf64(n), rm));
            } else {
                c.fp_set_s(d, cpu::frint_s(c, c.vsf32(n), rm));
            }
        }
        IntToFp(fbits) => {
            let ib = if wide { 64 } else { 32 };
            let uns = bits(w, 16, 1) != 0;
            let src = gpr(c, n);
            if fp64 {
                c.fp_set_d(d, cpu::fromint_d(c, src, ib, uns, fbits));
            } else {
                c.fp_set_s(d, cpu::fromint_s(c, src, ib, uns, fbits));
            }
        }
        FpToInt(fbits, rm) => {
            let ib = if wide { 64 } else { 32 };
            let uns = bits(w, 16, 1) != 0;
            let result = if fp64 {
                cpu::toint_d(c, c.vsf64(n), rm, fbits, ib, uns)
            } else {
                cpu::toint_s(c, c.vsf32(n), rm, fbits, ib, uns)
            };
            put_gpr(c, d, wide, result);
        }
        MoveFromVector => put_gpr(c, d, wide, if ty == 2 { c.vhi64(n) } else { c.vs64(n) }),
        MoveToVector => {
            let src = u128::from(gpr(c, n));
            c.v[d] = if ty == 2 {
                (src << 64) | (c.v[d] & u128::from(u64::MAX))
            } else {
                src & fp_mask
            };
        }
    }
}

fn binary(cpu: &mut Cpu, kind: Fop, fp64: bool, d: usize, n: usize, m: usize) {
    let op = if fp64 { cpu::fp_op_d } else { cpu::fp_op_s };
    op(cpu, kind, d as i32, n as i32, m as i32);
}
