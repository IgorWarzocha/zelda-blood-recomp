//! Resolve the arithmetic shape, register lanes, and signs at AOT admission.
use super::ir::{Insn, Stmt, t};
use crate::bits::bits;
use crate::runtime::{float, vector_fp};
use cpu::Fop;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lane {
    pub reg: u8,
    pub index: u8,
    pub negate: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Arithmetic {
    pub op: Fop,
    pub wide: bool,
    pub lanes: u8,
    pub operands: [[Option<Lane>; 4]; 3],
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
    // Estimate step semantics carry additional exceptional/intermediate
    // rounding rules. Retain the exact arithmetic helper for those families.
    if matches!(op, Fop::Recps | Fop::Rsqrts) {
        return None;
    }
    Some(Insn {
        addr: pc,
        word,
        stmts: vec![
            Stmt::Fp(Box::new(Arithmetic {
                op,
                wide,
                lanes,
                operands,
            })),
            Stmt::SetV {
                reg: d,
                hi: false,
                value: t(0),
            },
            Stmt::SetV {
                reg: d,
                hi: true,
                value: t(1),
            },
        ],
    })
}
