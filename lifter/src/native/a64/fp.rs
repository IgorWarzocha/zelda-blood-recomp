//! Resolve the arithmetic shape, register lanes, and signs at AOT admission.
use super::{
    common::rz,
    ir::{Expr, Insn, Stmt},
};
use crate::bits::bits;
use crate::runtime::{float, vector_fp, vector_fp_misc};
use crate::cpu_abi::{Estimate, Fop};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lane {
    pub reg: u8,
    pub index: u8,
    pub negate: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Arithmetic {
    pub op: Operation,
    pub wide: bool,
    pub lanes: u8,
    pub operands: [[Option<Lane>; 4]; 3],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Math(Fop),
    Estimate(Estimate),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IntConversion {
    pub source: Expr,
    pub source_wide: bool,
    pub wide: bool,
    pub unsigned: bool,
    pub lanes: u8,
    pub fraction: u8,
}

pub(in crate::native) fn lift_int_cast(pc: u64, word: u32) -> Option<Insn> {
    let n = bits(word, 5, 5);
    let reg = || Expr::V {
        reg: n as u8,
        hi: false,
    };
    let plan = if word & 0x5e00_0000 == 0x1e00_0000 {
        let float::Kind::IntToFp(fraction) = float::decode(word)? else {
            return None;
        };
        IntConversion {
            source: rz(n),
            source_wide: bits(word, 31, 1) != 0,
            wide: bits(word, 22, 1) != 0,
            unsigned: bits(word, 16, 1) != 0,
            lanes: 1,
            fraction: fraction as u8,
        }
    } else {
        let p = vector_fp_misc::decode(word)?;
        if !matches!(p.kind, vector_fp_misc::Kind::IntToFp) {
            return None;
        }
        let wide = p.size == 3;
        let lanes = if p.scalar {
            1
        } else {
            (8 << u32::from(p.q)) >> p.size
        };
        IntConversion {
            source: reg(),
            source_wide: wide,
            wide,
            unsigned: p.unsigned,
            lanes: lanes as u8,
            fraction: 0,
        }
    };
    Some(Insn {
        addr: pc,
        word,
        stmts: vec![
            Stmt::FpFromInt(plan),
            Stmt::SetPackedV {
                reg: bits(word, 0, 5) as u8,
                upper: false,
            },
        ],
    })
}

pub(in crate::native) fn lift(pc: u64, word: u32) -> Option<Insn> {
    let d = bits(word, 0, 5) as u8;
    let n = bits(word, 5, 5) as u8;
    let m = bits(word, 16, 5) as u8;
    let lane = |reg, index, negate| Some(Lane { reg, index, negate });
    let mut operands = [[None; 4]; 3];
    let (op, wide, lanes) = if word & 0x5e00_0000 == 0x1e00_0000 {
        let wide = bits(word, 22, 1) != 0;
        let op = match float::decode(word)? {
            float::Kind::Fma => {
                let a = bits(word, 10, 5) as u8;
                let neg_a = bits(word, 21, 1) != 0;
                let neg_n = neg_a ^ (bits(word, 15, 1) != 0);
                operands[0][0] = lane(a, 0, neg_a);
                operands[1][0] = lane(n, 0, neg_n);
                operands[2][0] = lane(m, 0, false);
                Fop::Madd
            }
            float::Kind::Binary(op) => {
                operands[0][0] = lane(n, 0, false);
                operands[1][0] = lane(m, 0, false);
                op
            }
            float::Kind::Sqrt => {
                operands[0][0] = lane(n, 0, false);
                Fop::Sqrt
            }
            _ => return None,
        };
        (op, wide, 1)
    } else {
        use vector_fp::Shape::*;
        let plan = vector_fp::decode(word)?;
        let lanes = plan.lanes as u8;
        for i in 0..lanes {
            let [a, b, c] = match plan.shape {
                Binary(op) => [
                    lane(n, i, matches!(op, Fop::Recps | Fop::Rsqrts)),
                    lane(m, i, false),
                    None,
                ],
                Pair(_) => {
                    let half = lanes / 2;
                    let (reg, index) = if i < half { (n, i) } else { (m, i - half) };
                    [
                        lane(reg, 2 * index, false),
                        lane(reg, 2 * index + 1, false),
                        None,
                    ]
                }
                MultiplyAdd {
                    subtract,
                    lane: index,
                } => [
                    lane(d, i, false),
                    lane(n, i, subtract),
                    lane(m, index.map_or(i, |k| k as u8), false),
                ],
                MultiplyLane { lane: index, .. } => {
                    [lane(n, i, false), lane(m, index as u8, false), None]
                }
                Compare(_) => return None,
            };
            for (slot, value) in operands.iter_mut().zip([a, b, c]) {
                slot[i as usize] = value;
            }
        }
        let op = match plan.shape {
            Binary(op) | Pair(op) => op,
            MultiplyAdd { .. } => Fop::Madd,
            MultiplyLane { extend, .. } => {
                if extend {
                    Fop::Mulx
                } else {
                    Fop::Mul
                }
            }
            Compare(_) => return None,
        };
        (op, plan.size == 3, lanes)
    };
    Some(packed(
        pc,
        word,
        d,
        Arithmetic {
            op: Operation::Math(op),
            wide,
            lanes,
            operands,
        },
    ))
}

pub(in crate::native) fn lift_misc(pc: u64, word: u32) -> Option<Insn> {
    let p = vector_fp_misc::decode(word)?;
    let reg = bits(word, 5, 5) as u8;
    let d = bits(word, 0, 5) as u8;
    let wide = p.size == 3;
    let mut operands = [[None; 4]; 3];
    use vector_fp_misc::Kind;
    let op = match p.kind {
        Kind::Sqrt => Operation::Math(Fop::Sqrt),
        Kind::Recip => Operation::Estimate(Estimate::Recpe),
        Kind::Rsqrt => Operation::Estimate(Estimate::Rsqrte),
        Kind::RecipExponent => Operation::Estimate(Estimate::Recpx),
        Kind::Pair(op) => {
            operands[0][0] = Some(Lane {
                reg,
                index: 0,
                negate: false,
            });
            operands[1][0] = Some(Lane {
                reg,
                index: 1,
                negate: false,
            });
            Operation::Math(op)
        }
        _ => return None,
    };
    let lanes = if p.scalar {
        1
    } else {
        ((8 << u32::from(p.q)) >> p.size) as u8
    };
    if !matches!(p.kind, Kind::Pair(_)) {
        for i in 0..lanes {
            operands[0][i as usize] = Some(Lane {
                reg,
                index: i,
                negate: false,
            });
        }
    }
    Some(packed(
        pc,
        word,
        d,
        Arithmetic {
            op,
            wide,
            lanes,
            operands,
        },
    ))
}

fn packed(pc: u64, word: u32, d: u8, plan: Arithmetic) -> Insn {
    Insn {
        addr: pc,
        word,
        stmts: vec![
            Stmt::Fp(Box::new(plan)),
            Stmt::SetPackedV {
                reg: d,
                upper: false,
            },
        ],
    }
}
