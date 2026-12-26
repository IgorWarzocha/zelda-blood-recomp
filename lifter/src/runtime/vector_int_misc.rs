//! Offline decoder for integer two-register and across-lane AdvSIMD.
use super::vector_int::{Lane, Lanes, Other};
use crate::bits::bits;
use crate::cpu_abi::Lop;

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum Kind {
    Lanes(Lanes),
    Reverse(u32, u32, u32),
    Not(bool),
    PairAdd(u32, bool, bool, bool),
    Reduce(i32, u32, bool, bool),
    Compare(u32, u32, u32, bool),
    ScalarAddPair,
}

pub(crate) fn decode(w: u32) -> Option<Kind> {
    use Kind::*;
    let scalar = super::simd_scalar(w)?;
    let q = bits(w, 30, 1) != 0;
    let u = bits(w, 29, 1) != 0;
    let sz = bits(w, 22, 2);
    let opc = bits(w, 12, 5);
    let count = if scalar { 1 } else { (8 << u32::from(q)) >> sz };
    if w & 0x013e_0c00 == 0x0030_0800 {
        if scalar {
            return (!u && sz == 3 && opc == 27).then_some(ScalarAddPair);
        }
        let op = match opc {
            3 => 1,
            10 => 2,
            26 => 3,
            27 if !u => 0,
            _ => return None,
        };
        return (sz < 3 && (sz < 2 || q)).then_some(Reduce(op, sz, q, u));
    }
    if w & 0x013e_0c00 != 0x0020_0800 {
        return None;
    }
    if matches!(opc, 18 | 20) {
        if sz == 3 || scalar && opc == 18 && !u {
            return None;
        }
        let op = match (opc, u) {
            (18, false) => Lop::Xtn,
            (18, true) => Lop::Sqxtun,
            (20, false) => Lop::Sqxtn,
            _ => Lop::Uqxtn,
        };
        let count = if scalar { 1 } else { 8 >> sz };
        let part = q && !scalar;
        return Some(Lanes(super::vector_int::Lanes {
            op,
            unsigned: false,
            width: sz,
            count,
            dst: Lane {
                size: sz,
                offset: u32::from(part) * count,
            },
            keep: part,
            src: Lane::low(sz + 1),
            rhs: Other::Immediate(0),
        }));
    }
    if opc == 19 {
        if scalar || sz == 3 || !u {
            return None;
        }
        let count = 8 >> sz;
        return Some(Lanes(super::vector_int::Lanes {
            op: Lop::Shll,
            unsigned: false,
            width: sz,
            count,
            dst: Lane::low(sz + 1),
            keep: false,
            src: Lane {
                size: sz,
                offset: u32::from(q) * count,
            },
            rhs: Other::Immediate(0),
        }));
    }
    if count == 0 {
        return None;
    }
    let (op, width, count) = match (opc, sz) {
        (0, _) | (1, _) if opc == 0 || !u => {
            let group = if opc == 1 {
                1
            } else if u {
                2
            } else {
                3
            };
            return (!scalar && sz < group).then_some(Reverse(sz, group, count));
        }
        (2 | 6, _) if !scalar && sz < 3 => return Some(PairAdd(sz, q, u, opc == 6)),
        (3, _) => (if u { Lop::Usqadd } else { Lop::Suqadd }, sz, count),
        (4, 0..=2) if !scalar => (if u { Lop::Clz } else { Lop::Cls }, sz, count),
        (5, 0) if !scalar && !u => (Lop::Cnt, 0, count),
        (5, 0) if !scalar => return Some(Not(q)),
        (5, 1) if !scalar && u => (Lop::Rbit, 0, 8 << u32::from(q)),
        (7, _) => (if u { Lop::Sqneg } else { Lop::Sqabs }, sz, count),
        (8 | 9 | 11, _) if !scalar || sz == 3 => return Some(Compare(sz, count, opc, u)),
        (10, _) if !u && (!scalar || sz == 3) => return Some(Compare(sz, count, opc, u)),
        _ => return None,
    };
    Some(Lanes(super::vector_int::Lanes::same(
        op,
        false,
        width,
        count,
        Other::Immediate(0),
    )))
}
