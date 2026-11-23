//! Typed lane plan for integer AdvSIMD. The CPU helper snapshots all operands
//! before a write so aliasing Vd with either source preserves the instruction.
use crate::bits::bits;
use cpu::{Cpu, LOP_U, Lop, lane_get, lane_set};

#[derive(Clone, Copy)]
pub(super) struct Lane {
    pub size: u32,
    pub offset: u32,
}

#[derive(Clone, Copy)]
pub(super) enum Other {
    Register {
        reg: u32,
        lane: Lane,
        index: Option<u32>,
    },
    Immediate(u64),
}

#[derive(Clone, Copy)]
pub(super) struct Lanes {
    pub op: Lop,
    pub unsigned: bool,
    pub width: u32,
    pub count: u32,
    pub dst: Lane,
    pub keep: bool,
    pub src: Lane,
    pub rhs: Other,
}

impl Lane {
    pub fn low(size: u32) -> Self {
        Self { size, offset: 0 }
    }
}

impl Lanes {
    pub fn same(op: Lop, unsigned: bool, size: u32, count: u32, rhs: Other) -> Self {
        Self {
            op,
            unsigned,
            width: size,
            count,
            dst: Lane::low(size),
            keep: false,
            src: Lane::low(size),
            rhs,
        }
    }
    pub fn execute(self, c: &mut Cpu, w: u32) {
        let d = bits(w, 0, 5) as i32;
        let n = bits(w, 5, 5) as i32;
        let (m, s, off, idx, imm) = match self.rhs {
            Other::Register { reg, lane, index } => (
                reg as i32,
                lane.size as i32,
                lane.offset as i32,
                index.map_or(-1, |i| i as i32),
                0,
            ),
            Other::Immediate(imm) => (-1, 0, 0, -1, imm),
        };
        cpu::sl_gen(
            c,
            self.op as i32 | if self.unsigned { LOP_U } else { 0 },
            self.width as i32,
            self.count as i32,
            d,
            self.dst.size as i32,
            self.dst.offset as i32,
            self.keep,
            n,
            self.src.size as i32,
            self.src.offset as i32,
            m,
            s,
            off,
            idx,
            imm,
        );
    }
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Lanes(Lanes),
    Same {
        size: u32,
        count: u32,
        opc: u32,
        unsigned: bool,
        index: Option<u32>,
        m: u32,
    },
    Logic {
        count: u32,
        op: u32,
    },
    Pmull {
        part: u32,
    },
    Dot {
        unsigned: bool,
        q: u32,
    },
}

pub(super) fn decode(w: u32) -> Option<Kind> {
    if w & 0x9fe0_fc00 == 0x0e80_9400 {
        return Some(Kind::Dot {
            unsigned: bits(w, 29, 1) != 0,
            q: bits(w, 30, 1),
        });
    }
    let scalar = super::simd_scalar(w)?;
    let q = bits(w, 30, 1);
    let u = bits(w, 29, 1) != 0;
    let size = bits(w, 22, 2);
    let m = bits(w, 16, 5);
    let count = if scalar { 1 } else { (8 << q) >> size };
    if w & 0x0120_0400 == 0x0020_0400 {
        let opc = bits(w, 11, 5);
        if opc >= 24 || (!scalar && size == 3 && q == 0 && opc != 3) {
            return None;
        }
        if scalar
            && !matches!(opc, 1 | 5 | 9 | 11 | 22)
            && !(size == 3 && matches!(opc, 6 | 7 | 8 | 10 | 16 | 17))
        {
            return None;
        }
        if !scalar && size == 3 && matches!(opc, 0 | 2 | 4 | 12..=15 | 18..=22) {
            return None;
        }
        if opc == 3 {
            return Some(Kind::Logic {
                count: 1 + q,
                op: u32::from(u) * 4 + size,
            });
        }
        let lane = match opc {
            0 => Some((Lop::Hadd, u)),
            1 => Some((if u { Lop::Uqadd } else { Lop::Sqadd }, false)),
            2 => Some((Lop::Rhadd, u)),
            4 => Some((Lop::Hsub, u)),
            5 => Some((if u { Lop::Uqsub } else { Lop::Sqsub }, false)),
            8 => Some((Lop::Shl, u)),
            9 => Some((Lop::Qshl, u)),
            10 => Some((Lop::Rshl, u)),
            11 => Some((Lop::Qrshl, u)),
            14 => Some((Lop::Abd, u)),
            15 => Some((Lop::Aba, u)),
            19 if u && size == 0 => Some((Lop::Pmul, false)),
            19 if u => return None,
            22 if matches!(size, 1 | 2) => {
                Some((if u { Lop::Sqrdmulh } else { Lop::Sqdmulh }, false))
            }
            22 | 23 if opc == 22 || u => return None,
            _ => None,
        };
        if let Some((op, unsigned)) = lane {
            return Some(Kind::Lanes(Lanes::same(
                op,
                unsigned,
                size,
                count,
                Other::Register {
                    reg: m,
                    lane: Lane::low(size),
                    index: None,
                },
            )));
        }
        return Some(Kind::Same {
            size,
            count,
            opc,
            unsigned: u,
            index: None,
            m,
        });
    }
    if w & 0x0120_0c00 == 0x0020_0000 {
        return different(scalar, q, u, size, m, bits(w, 12, 4));
    }
    if w & 0x0100_0400 == 0x0100_0000 {
        return indexed(w, scalar, q, u, size);
    }
    None
}

fn different(scalar: bool, q: u32, u: bool, sz: u32, m: u32, opc: u32) -> Option<Kind> {
    if scalar && (u || !matches!(opc, 9 | 11 | 13) || !matches!(sz, 1 | 2)) {
        return None;
    }
    if opc == 14 {
        if u || !matches!(sz, 0 | 3) {
            return None;
        }
        if sz == 3 {
            return Some(Kind::Pmull { part: q });
        }
    }
    if sz == 3 {
        return None;
    }
    let count = if scalar { 1 } else { 8 >> sz };
    let off = if scalar { 0 } else { q * count };
    let mut dst = Lane::low(sz + 1);
    let mut src = Lane {
        size: sz,
        offset: off,
    };
    let mut rhs = src;
    let op = match opc {
        0 => Lop::Addl,
        2 => Lop::Subl,
        5 => Lop::Abal,
        7 => Lop::Abdl,
        8 => Lop::Mlal,
        10 => Lop::Mlsl,
        12 => Lop::Mull,
        9 | 11 | 13 if matches!(sz, 1 | 2) && !u => match opc {
            9 => Lop::Sqdmlal,
            11 => Lop::Sqdmlsl,
            _ => Lop::Sqdmull,
        },
        14 => Lop::Pmull,
        4 | 6 => {
            dst = Lane {
                size: sz,
                offset: off,
            };
            src = Lane::low(sz + 1);
            rhs = src;
            match (opc, u) {
                (4, false) => Lop::Addhn,
                (4, true) => Lop::Raddhn,
                (6, false) => Lop::Subhn,
                _ => Lop::Rsubhn,
            }
        }
        1 | 3 => {
            src = Lane::low(sz + 1);
            if opc == 1 { Lop::Addw } else { Lop::Subw }
        }
        _ => return None,
    };
    Some(Kind::Lanes(Lanes {
        op,
        unsigned: u && !matches!(opc, 4 | 6),
        width: sz,
        count,
        dst,
        keep: dst.offset != 0,
        src,
        rhs: Other::Register {
            reg: m,
            lane: rhs,
            index: None,
        },
    }))
}

fn indexed(w: u32, scalar: bool, q: u32, u: bool, sz: u32) -> Option<Kind> {
    let opc = bits(w, 12, 4);
    if matches!(opc, 1 | 5 | 9) && (!u || opc == 9) {
        return None;
    }
    let h = bits(w, 11, 1);
    let l = bits(w, 21, 1);
    let (idx, m) = match sz {
        1 => ((h << 2) | (l << 1) | bits(w, 20, 1), bits(w, 16, 4)),
        2 => ((h << 1) | l, bits(w, 16, 5)),
        _ => return None,
    };
    let count = if scalar { 1 } else { (8 << q) >> sz };
    if !scalar && matches!((u, opc), (false, 8) | (true, 0 | 4)) {
        return Some(Kind::Same {
            size: sz,
            count,
            opc: if opc == 8 { 19 } else { 18 },
            unsigned: opc == 4,
            index: Some(idx),
            m,
        });
    }
    let (op, wide, saturating) = match opc {
        2 if !scalar => (Lop::Mlal, true, false),
        6 if !scalar => (Lop::Mlsl, true, false),
        10 if !scalar => (Lop::Mull, true, false),
        3 => (Lop::Sqdmlal, true, true),
        7 => (Lop::Sqdmlsl, true, true),
        11 => (Lop::Sqdmull, true, true),
        12 => (Lop::Sqdmulh, false, true),
        13 => (Lop::Sqrdmulh, false, true),
        _ => return None,
    };
    if saturating && u {
        return None;
    }
    let count = if wide && !scalar { 8 >> sz } else { count };
    Some(Kind::Lanes(Lanes {
        op,
        unsigned: u,
        width: sz,
        count,
        dst: Lane::low(sz + u32::from(wide)),
        keep: false,
        src: Lane {
            size: sz,
            offset: if wide && !scalar { q * count } else { 0 },
        },
        rhs: Other::Register {
            reg: m,
            lane: Lane::low(sz),
            index: Some(idx),
        },
    }))
}

pub(super) fn execute(c: &mut Cpu, w: u32, kind: Kind) {
    let d = bits(w, 0, 5) as usize;
    let n = bits(w, 5, 5) as usize;
    let m = bits(w, 16, 5) as usize;
    match kind {
        Kind::Lanes(plan) => plan.execute(c, w),
        Kind::Dot { unsigned, q } => {
            cpu::sl_dot(c, unsigned, q as i32, d as i32, n as i32, m as i32)
        }
        Kind::Pmull { part } => cpu::sl_pmull64(c, part as i32, d as i32, n as i32, m as i32),
        Kind::Logic { count, op } => {
            let (a, b, d0) = (c.v[n], c.v[m], c.v[d]);
            let bits = match op {
                0 => a & b,
                1 => a & !b,
                2 => a | b,
                3 => a | !b,
                4 => a ^ b,
                5 => (d0 & a) | (!d0 & b),
                6 => (d0 & !b) | (a & b),
                _ => (d0 & b) | (a & !b),
            };
            c.vw(d, count == 2, bits);
        }
        Kind::Same {
            size,
            count,
            opc,
            unsigned,
            index,
            m,
        } => {
            let (a, b, old) = (c.v[n], c.v[m as usize], c.v[d]);
            let mut result = 0;
            for i in 0..count {
                let (x, y) = if matches!(opc, 20 | 21 | 23) {
                    let (src, lane) = if i < count / 2 {
                        (a, i)
                    } else {
                        (b, i - count / 2)
                    };
                    (
                        lane_get(src, size, 2 * lane),
                        lane_get(src, size, 2 * lane + 1),
                    )
                } else {
                    (lane_get(a, size, i), lane_get(b, size, index.unwrap_or(i)))
                };
                let cmp = if unsigned {
                    x.cmp(&y)
                } else {
                    signed(x, size).cmp(&signed(y, size))
                };
                let o = lane_get(old, size, i);
                let v = match opc {
                    6 => mask(cmp.is_gt()),
                    7 => mask(cmp.is_ge()),
                    12 | 20 if cmp.is_ge() => x,
                    12 | 20 => y,
                    13 | 21 if cmp.is_le() => x,
                    13 | 21 => y,
                    16 if unsigned => x.wrapping_sub(y),
                    16 | 23 => x.wrapping_add(y),
                    17 => mask(if unsigned { x == y } else { x & y != 0 }),
                    18 if unsigned => o.wrapping_sub(x.wrapping_mul(y)),
                    18 => o.wrapping_add(x.wrapping_mul(y)),
                    19 => x.wrapping_mul(y),
                    _ => unreachable!(),
                };
                lane_set(&mut result, size, i, v);
            }
            c.v[d] = result;
        }
    }
}

pub(super) fn mask(condition: bool) -> u64 {
    0u64.wrapping_sub(u64::from(condition))
}

pub(super) fn signed(value: u64, size: u32) -> i64 {
    let shift = 64 - (8 << size);
    ((value << shift) as i64) >> shift
}
