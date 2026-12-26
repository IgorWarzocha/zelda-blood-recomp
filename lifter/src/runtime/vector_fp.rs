//! Offline decoder for vector FP arithmetic.
use crate::bits::bits;
use crate::cpu_abi::Fop;

#[derive(Clone, Copy)]
pub(crate) enum Shape {
    Binary(Fop),
    Compare(i32),
    Pair(Fop),
    MultiplyAdd { subtract: bool, lane: Option<u32> },
    MultiplyLane { extend: bool, lane: u32 },
}

#[derive(Clone, Copy)]
pub(crate) struct Plan {
    pub size: u32,
    pub lanes: u32,
    pub shape: Shape,
}

pub(crate) fn decode(w: u32) -> Option<Plan> {
    let scalar = super::simd_scalar(w)?;
    let q = bits(w, 30, 1);
    let size = 2 + bits(w, 22, 1);
    if !scalar && size == 3 && q == 0 {
        return None;
    }
    let lanes = if scalar { 1 } else { (8 << q) >> size };
    let u = bits(w, 29, 1);
    let a = bits(w, 23, 1);
    let op = bits(w, 11, 5);
    let shape = if w & 0x0120_0400 == 0x0020_0400 && op >= 24 {
        match (u, a, op) {
            (0, 0, 28) => Shape::Compare(0),
            (1, 0, 28) => Shape::Compare(1),
            (1, 1, 28) => Shape::Compare(2),
            (1, 0, 29) => Shape::Compare(3),
            (1, 1, 29) => Shape::Compare(4),
            (0, 0, 27) => Shape::Binary(Fop::Mulx),
            (0, 0, 31) => Shape::Binary(Fop::Recps),
            (0, 1, 31) => Shape::Binary(Fop::Rsqrts),
            (1, 1, 26) => Shape::Binary(Fop::Abd),
            _ if scalar => return None,
            (1, 0, 24) => Shape::Pair(Fop::Maxnm),
            (1, 1, 24) => Shape::Pair(Fop::Minnm),
            (1, 0, 26) => Shape::Pair(Fop::Add),
            (1, 0, 30) => Shape::Pair(Fop::Max),
            (1, 1, 30) => Shape::Pair(Fop::Min),
            (0, _, 25) => Shape::MultiplyAdd {
                subtract: a != 0,
                lane: None,
            },
            (0, 0, 24) => Shape::Binary(Fop::Maxnm),
            (0, 0, 26) => Shape::Binary(Fop::Add),
            (0, 0, 30) => Shape::Binary(Fop::Max),
            (0, 1, 24) => Shape::Binary(Fop::Minnm),
            (0, 1, 26) => Shape::Binary(Fop::Sub),
            (0, 1, 30) => Shape::Binary(Fop::Min),
            (1, 0, 27) => Shape::Binary(Fop::Mul),
            (1, 0, 31) => Shape::Binary(Fop::Div),
            _ => return None,
        }
    } else if w & 0x0100_0400 == 0x0100_0000 && a != 0 {
        let l = bits(w, 21, 1);
        let h = bits(w, 11, 1);
        if size == 3 && l != 0 {
            return None;
        }
        let lane = if size == 3 { h } else { (h << 1) | l };
        match (u, bits(w, 12, 4)) {
            (0, 1) => Shape::MultiplyAdd {
                subtract: false,
                lane: Some(lane),
            },
            (0, 5) => Shape::MultiplyAdd {
                subtract: true,
                lane: Some(lane),
            },
            (_, 9) => Shape::MultiplyLane {
                extend: u != 0,
                lane,
            },
            _ => return None,
        }
    } else {
        return None;
    };
    Some(Plan { size, lanes, shape })
}
