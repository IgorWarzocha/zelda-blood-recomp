//! Offline scalar FP decoder for the Cranelift lifter.
use crate::bits::bits;
use crate::cpu_abi::Fop;

#[derive(Clone, Copy)]
#[allow(dead_code)]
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
