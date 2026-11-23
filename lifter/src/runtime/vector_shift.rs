//! Fixed-point conversion, immediate shifts and narrowing/widening.
use super::vector_int::{Lane, Lanes, Other, signed};
use crate::bits::bits;
use cpu::{Cpu, Lop, lane_get, lane_set};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Lanes(Lanes),
    Shift {
        size: u32,
        count: u32,
        amount: u32,
        op: Shift,
    },
    Fixed {
        size: u32,
        count: u32,
        bits: u32,
        unsigned: bool,
        to_float: bool,
    },
}
#[derive(Clone, Copy)]
pub(crate) enum Shift {
    Left,
    Right { unsigned: bool, add: bool },
}

pub(crate) fn decode(w: u32) -> Option<Kind> {
    if w & 0x0100_0400 != 0x0100_0400 {
        return None;
    }
    let scalar = super::simd_scalar(w)?;
    let q = bits(w, 30, 1);
    let u = bits(w, 29, 1) != 0;
    let h = bits(w, 19, 4);
    if h == 0 {
        return None;
    } // modified immediate, decoded separately
    let sz = 31 - h.leading_zeros();
    let width = 8 << sz;
    let imm = h << 3 | bits(w, 16, 3);
    let rsh = 2 * width - imm;
    let lsh = imm - width;
    let opc = bits(w, 11, 5);
    let count = if scalar { 1 } else { (8 << q) >> sz };
    if matches!(opc, 28 | 31) {
        return (sz >= 2 && count != 0).then_some(Kind::Fixed {
            size: sz,
            count,
            bits: rsh,
            unsigned: u,
            to_float: opc == 28,
        });
    }
    if matches!(opc, 16..=19) {
        if sz == 3 || scalar && !u && opc < 18 {
            return None;
        }
        let op = match (opc, u) {
            (16, false) => Lop::Shrn,
            (17, false) => Lop::Rshrn,
            (16, true) => Lop::Qshrun,
            (17, true) => Lop::Qrshrun,
            (18, _) => Lop::Qshrn,
            _ => Lop::Qrshrn,
        };
        let count = if scalar { 1 } else { 8 >> sz };
        let part = if scalar { 0 } else { q };
        return Some(Kind::Lanes(Lanes {
            op,
            unsigned: opc >= 18 && u,
            width: sz,
            count,
            dst: Lane {
                size: sz,
                offset: part * count,
            },
            keep: part != 0,
            src: Lane::low(sz + 1),
            rhs: Other::Immediate(rsh.into()),
        }));
    }
    if opc == 20 {
        if scalar || sz == 3 {
            return None;
        }
        let count = 8 >> sz;
        return Some(Kind::Lanes(Lanes {
            op: Lop::Shlli,
            unsigned: u,
            width: sz,
            count,
            dst: Lane::low(sz + 1),
            keep: false,
            src: Lane {
                size: sz,
                offset: q * count,
            },
            rhs: Other::Immediate(lsh.into()),
        }));
    }
    if count == 0 || scalar && sz != 3 && !matches!(opc, 12 | 14) {
        return None;
    }
    let (op, unsigned, amt) = match opc {
        0 | 2 => {
            return Some(Kind::Shift {
                size: sz,
                count,
                amount: rsh,
                op: Shift::Right {
                    unsigned: u,
                    add: opc == 2,
                },
            });
        }
        4 => (Lop::Rshri, u, rsh),
        6 => (Lop::Rsrai, u, rsh),
        8 if u => (Lop::Sri, false, rsh),
        10 if u => (Lop::Sli, false, lsh),
        10 => {
            return Some(Kind::Shift {
                size: sz,
                count,
                amount: lsh,
                op: Shift::Left,
            });
        }
        12 if u => (Lop::Qshlui, false, lsh),
        14 => (Lop::Qshli, u, lsh),
        _ => return None,
    };
    Some(Kind::Lanes(Lanes::same(
        op,
        unsigned,
        sz,
        count,
        Other::Immediate(amt.into()),
    )))
}

pub(super) fn execute(c: &mut Cpu, w: u32, kind: Kind) {
    let d = bits(w, 0, 5) as usize;
    let n = bits(w, 5, 5) as usize;
    let mut result = 0;
    match kind {
        Kind::Lanes(plan) => {
            plan.execute(c, w);
            return;
        }
        Kind::Shift {
            size,
            count,
            amount,
            op,
        } => {
            for i in 0..count {
                let x = lane_get(c.v[n], size, i);
                let width = 8 << size;
                let value = match op {
                    Shift::Left => x << amount,
                    Shift::Right { unsigned, add } => {
                        let term = if unsigned {
                            if amount >= width { 0 } else { x >> amount }
                        } else {
                            (signed(x, size) >> amount.min(width - 1)) as u64
                        };
                        if add {
                            lane_get(c.v[d], size, i).wrapping_add(term)
                        } else {
                            term
                        }
                    }
                };
                lane_set(&mut result, size, i, value);
            }
        }
        Kind::Fixed {
            size,
            count,
            bits,
            unsigned,
            to_float,
        } => {
            for i in 0..count {
                let value = lane_get(c.v[n], size, i);
                let converted = match (size, to_float) {
                    (2, true) => cpu::fromint_s(c, value, 32, unsigned, bits)
                        .to_bits()
                        .into(),
                    (2, false) => {
                        cpu::toint_s(c, f32::from_bits(value as u32), 3, bits, 32, unsigned)
                    }
                    (_, true) => cpu::fromint_d(c, value, 64, unsigned, bits).to_bits(),
                    (_, false) => cpu::toint_d(c, f64::from_bits(value), 3, bits, 64, unsigned),
                };
                lane_set(&mut result, size, i, converted);
            }
        }
    }
    c.v[d] = result;
}
