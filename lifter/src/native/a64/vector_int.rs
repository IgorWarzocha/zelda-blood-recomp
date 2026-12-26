//! Native integer SIMD shapes derived from the same decoder as the Rust
//! fallback. Register identities and lane geometry are compile-time facts.
use super::{common::*, ir::*};
use crate::runtime::{
    Operation, vector_fp, vector_fp_misc as fp_misc, vector_int as three, vector_int_misc as two,
    vector_shift as shifts,
};
use crate::cpu_abi::Lop;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native) struct Input {
    pub reg: u8,
    pub size: u8,
    pub start: u8,
    pub splat: bool,
}

impl Input {
    pub fn span(self, count: u8) -> (u16, u16) {
        let bits = 8u16 << self.size;
        let start = u16::from(self.start) * bits;
        let count = if self.splat { 1 } else { count };
        (start, start + u16::from(count) * bits)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native) enum Op {
    Add,
    Sub,
    Mul,
    Saturate {
        sub: bool,
        unsigned: bool,
    },
    NarrowSat {
        in_unsigned: bool,
        out_unsigned: bool,
    },
    ShiftSat {
        amount: u8,
        in_unsigned: bool,
        out_unsigned: bool,
    },
    ShiftNarrowSat {
        amount: u8,
        round: bool,
        in_unsigned: bool,
        out_unsigned: bool,
    },
    SaturateUnary {
        absolute: bool,
    },
    HalfSub {
        unsigned: bool,
    },
    WidenPair {
        unsigned: bool,
    },
    Reduce {
        op: u8,
        unsigned: bool,
    },
    AccMul {
        sub: bool,
    },
    Compare(IntCC),
    TestBits,
    MinMax {
        max: bool,
        unsigned: bool,
    },
    Pair {
        op: PairOp,
    },
    Logic(u8),
    Abs,
    Neg,
    Not,
    FpSign {
        negate: bool,
    },
    FpMask {
        relation: FloatCC,
        absolute: bool,
        swap: bool,
    },
    Left(u8),
    Right {
        amount: u8,
        unsigned: bool,
        round: bool,
        add: bool,
    },
    WidenLeft {
        amount: u8,
        unsigned: bool,
    },
    NarrowRight {
        amount: u8,
        round: bool,
    },
    NarrowHigh {
        sub: bool,
        round: bool,
    },
    ShiftInsert {
        amount: u8,
        left: bool,
    },
    VariableShift {
        unsigned: bool,
        round: bool,
    },
    Widen {
        op: Lop,
        unsigned: bool,
    },
    AbsDiff {
        unsigned: bool,
        add: bool,
    },
    HalfAdd {
        unsigned: bool,
        round: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native) enum PairOp {
    Add,
    MinMax { max: bool, unsigned: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub(in crate::native) op: Op,
    pub(in crate::native) left: Input,
    pub(in crate::native) right: Option<Input>,
    pub(in crate::native) acc: Option<Input>,
    pub(in crate::native) size: u8,
    pub(in crate::native) count: u8,
}

pub(in crate::native) fn lift(pc: u64, word: u32, operation: Operation) -> Option<Insn> {
    let d = field(word, 0, 5) as u8;
    let n = field(word, 5, 5) as u8;
    let input = |reg, size: u32| Input {
        reg,
        size: size as u8,
        start: 0,
        splat: false,
    };
    let simple = |size, count: u32, op, right, accum: bool| Plan {
        op,
        left: input(n, size),
        right,
        acc: accum.then(|| input(d, size)),
        size: size as u8,
        count: count as u8,
    };
    let compare = |condition, swap| Op::FpMask {
        relation: match condition {
            0 => FloatCC::Equal,
            1 | 3 => FloatCC::GreaterThanOrEqual,
            _ => FloatCC::GreaterThan,
        },
        absolute: condition >= 3,
        swap,
    };
    let mut upper = false;
    let plan = match operation {
        Operation::VectorFp => {
            let p = vector_fp::decode(word)?;
            let vector_fp::Shape::Compare(condition) = p.shape else {
                return None;
            };
            simple(
                p.size,
                p.lanes,
                compare(condition, false),
                Some(input(field(word, 16, 5) as u8, p.size)),
                false,
            )
        }
        Operation::VectorFpMisc => {
            use fp_misc::Kind::*;
            let p = fp_misc::decode(word)?;
            let size = if matches!(p.kind, HalfAbs | HalfNeg) {
                1
            } else {
                p.size
            };
            let count = if p.scalar {
                1
            } else {
                (8 << u32::from(p.q)) >> size
            };
            let op = match p.kind {
                Abs | HalfAbs => Op::FpSign { negate: false },
                Neg | HalfNeg => Op::FpSign { negate: true },
                CompareZero(condition, swap) => compare(condition, swap),
                _ => return None,
            };
            simple(size, count, op, None, false)
        }
        Operation::VectorInt => match three::decode(word)? {
            three::Kind::Lanes(lanes) => {
                upper = lanes.keep;
                from_lanes(lanes, n, d)?
            }
            three::Kind::Logic { count, op } => simple(
                3,
                count,
                Op::Logic(op as u8),
                Some(input(field(word, 16, 5) as u8, 3)),
                op >= 5,
            ),
            three::Kind::Same {
                size,
                count,
                opc,
                unsigned,
                index,
                m,
            } => {
                use IntCC::*;
                let mut rhs = input(m as u8, size);
                if let Some(index) = index {
                    rhs.start = index as u8;
                    rhs.splat = true;
                }
                let op = match opc {
                    6 => Op::Compare(if unsigned {
                        UnsignedGreaterThan
                    } else {
                        SignedGreaterThan
                    }),
                    7 => Op::Compare(if unsigned {
                        UnsignedGreaterThanOrEqual
                    } else {
                        SignedGreaterThanOrEqual
                    }),
                    12 | 13 => Op::MinMax {
                        max: opc == 12,
                        unsigned,
                    },
                    16 if unsigned => Op::Sub,
                    16 => Op::Add,
                    17 if unsigned => Op::Compare(Equal),
                    17 => Op::TestBits,
                    18 => Op::AccMul { sub: unsigned },
                    19 => Op::Mul,
                    20 | 21 => Op::Pair {
                        op: PairOp::MinMax {
                            max: opc == 20,
                            unsigned,
                        },
                    },
                    23 => Op::Pair { op: PairOp::Add },
                    _ => return None,
                };
                simple(size, count, op, Some(rhs), opc == 18)
            }
            _ => return None,
        },
        Operation::VectorIntMisc => match two::decode(word)? {
            two::Kind::Lanes(lanes) => {
                upper = lanes.keep;
                from_lanes(lanes, n, d)?
            }
            two::Kind::PairAdd(size, wide, unsigned, accumulate) => simple(
                size + 1,
                (4 << u32::from(wide)) >> size,
                Op::WidenPair { unsigned },
                None,
                accumulate,
            ),
            two::Kind::Reduce(op, size, wide, unsigned) => simple(
                size,
                (8 << u32::from(wide)) >> size,
                Op::Reduce {
                    op: op as u8,
                    unsigned,
                },
                None,
                false,
            ),
            two::Kind::ScalarAddPair => simple(
                3,
                2,
                Op::Reduce {
                    op: 0,
                    unsigned: false,
                },
                None,
                false,
            ),
            two::Kind::Not(q) => simple(3, 1 + u32::from(q), Op::Not, None, false),
            two::Kind::Reverse(size, group, count) => {
                let bytes = 1 << size;
                let width = count * bytes;
                let mask = std::array::from_fn(|i| {
                    let i = i as u32;
                    if i >= width {
                        return 0; // the upper half is cleared on writeback
                    }
                    let group = 1 << group;
                    ((i & !(group - 1)) + group - bytes - (i & (group - bytes)) + (i & (bytes - 1)))
                        as u8
                });
                let mut stmts = vec![Stmt::VectorShuffle {
                    sources: [n, n],
                    mask,
                    wide: width == 16,
                }];
                stmts.push(Stmt::SetPackedV {
                    reg: d,
                    upper: false,
                });
                return Some(Insn {
                    addr: pc,
                    word,
                    stmts,
                });
            }
            two::Kind::Compare(size, count, opc, unsigned) => {
                use IntCC::*;
                let op = match (opc, unsigned) {
                    (8, false) => Op::Compare(SignedGreaterThan),
                    (8, true) => Op::Compare(SignedGreaterThanOrEqual),
                    (9, false) => Op::Compare(Equal),
                    (9, true) => Op::Compare(SignedLessThanOrEqual),
                    (10, _) => Op::Compare(SignedLessThan),
                    (11, false) => Op::Abs,
                    (11, true) => Op::Neg,
                    _ => return None,
                };
                simple(size, count, op, None, false)
            }
        },
        Operation::VectorShift => match shifts::decode(word)? {
            shifts::Kind::Lanes(lanes) => {
                upper = lanes.keep;
                from_lanes(lanes, n, d)?
            }
            shifts::Kind::Shift {
                size,
                count,
                amount,
                op,
            } => match op {
                shifts::Shift::Left => simple(size, count, Op::Left(amount as u8), None, false),
                shifts::Shift::Right { unsigned, add } => simple(
                    size,
                    count,
                    Op::Right {
                        amount: amount as u8,
                        unsigned,
                        round: false,
                        add,
                    },
                    None,
                    add,
                ),
            },
            _ => return None,
        },
        _ => return None,
    };
    let stmts = vec![
        Stmt::VectorInt(Box::new(plan)),
        Stmt::SetPackedV { reg: d, upper },
    ];
    Some(Insn {
        addr: pc,
        word,
        stmts,
    })
}

fn from_lanes(l: three::Lanes, n: u8, d: u8) -> Option<Plan> {
    use Lop::*;
    let immediate = match l.rhs {
        three::Other::Immediate(amount) => amount as u8,
        _ => 0,
    };
    let op = match l.op {
        Addl | Subl | Addw | Subw | Mull | Mlal | Mlsl | Abdl | Abal => Op::Widen {
            op: l.op,
            unsigned: l.unsigned,
        },
        Shlli => Op::WidenLeft {
            amount: immediate,
            unsigned: l.unsigned,
        },
        Shll => Op::WidenLeft {
            amount: 8 << l.width,
            unsigned: true,
        },
        Sqadd | Uqadd | Sqsub | Uqsub => Op::Saturate {
            sub: matches!(l.op, Sqsub | Uqsub),
            unsigned: matches!(l.op, Uqadd | Uqsub),
        },
        Qshli | Qshlui => Op::ShiftSat {
            amount: immediate,
            in_unsigned: l.unsigned,
            out_unsigned: l.unsigned || l.op == Qshlui,
        },
        Qshrn | Qrshrn | Qshrun | Qrshrun => Op::ShiftNarrowSat {
            amount: immediate,
            round: matches!(l.op, Qrshrn | Qrshrun),
            in_unsigned: l.unsigned,
            out_unsigned: l.unsigned || matches!(l.op, Qshrun | Qrshrun),
        },
        Sqabs | Sqneg => Op::SaturateUnary {
            absolute: l.op == Sqabs,
        },
        Hsub => Op::HalfSub {
            unsigned: l.unsigned,
        },
        Sqxtn | Uqxtn | Sqxtun => Op::NarrowSat {
            in_unsigned: l.op == Uqxtn,
            out_unsigned: l.op != Sqxtn,
        },
        Xtn | Shrn | Rshrn => Op::NarrowRight {
            amount: immediate,
            round: l.op == Rshrn,
        },
        Addhn | Subhn | Raddhn | Rsubhn => Op::NarrowHigh {
            sub: matches!(l.op, Subhn | Rsubhn),
            round: matches!(l.op, Raddhn | Rsubhn),
        },
        Shl | Rshl if l.count <= 4 => Op::VariableShift {
            unsigned: l.unsigned,
            round: l.op == Rshl,
        },
        Rshri | Rsrai => Op::Right {
            amount: immediate,
            unsigned: l.unsigned,
            round: true,
            add: l.op == Rsrai,
        },
        Sri | Sli => Op::ShiftInsert {
            amount: immediate,
            left: l.op == Sli,
        },
        Abd | Aba => Op::AbsDiff {
            unsigned: l.unsigned,
            add: l.op == Aba,
        },
        Hadd | Rhadd => Op::HalfAdd {
            unsigned: l.unsigned,
            round: l.op == Rhadd,
        },
        _ => return None,
    };
    let read = |reg: u32, lane: three::Lane, index: Option<u32>| Input {
        reg: reg as u8,
        size: lane.size as u8,
        start: index.unwrap_or(lane.offset) as u8,
        splat: index.is_some(),
    };
    let right = match l.rhs {
        three::Other::Register { reg, lane, index } => Some(read(reg, lane, index)),
        three::Other::Immediate(_) => None,
    };
    let accumulate = matches!(l.op, Mlal | Mlsl | Abal | Aba | Rsrai | Sri | Sli);
    let acc = accumulate.then(|| read(u32::from(d), l.dst, None));
    Some(Plan {
        op,
        left: read(u32::from(n), l.src, None),
        right,
        acc,
        size: l.dst.size as u8,
        count: l.count as u8,
    })
}
