//! Offline decoder for FP conversions, estimates, reductions, and unary vector operations.
use crate::bits::bits;
use crate::cpu_abi::{Fop, Lop};

#[derive(Clone, Copy)]
#[allow(dead_code)]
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
