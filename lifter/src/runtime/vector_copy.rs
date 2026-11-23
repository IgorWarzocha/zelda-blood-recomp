//! AdvSIMD lane copies, permutes and table lookups.
use super::{gpr, put_gpr};
use crate::bits::{bits, sext};
use cpu::{Cpu, lane_get, lane_set};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    ScalarDup,
    Dup,
    DupGeneral,
    Insert,
    InsertGeneral,
    Smov,
    Umov,
    Permute,
    Extract,
    Table,
}

pub(super) fn decode(w: u32) -> Option<Kind> {
    use Kind::*;
    let q = bits(w, 30, 1);
    let op = bits(w, 29, 1);
    let size = bits(w, 22, 2);
    if w & 0xdf20_8400 == 0x5e00_0400 {
        return (op == 0 && bits(w, 11, 4) == 0 && bits(w, 16, 5).trailing_zeros() <= 3)
            .then_some(ScalarDup);
    }
    if w & 0x9fe0_8400 == 0x0e00_0400 {
        let sz = bits(w, 16, 5).trailing_zeros();
        if sz > 3 {
            return None;
        }
        if op != 0 {
            return (q != 0).then_some(Insert);
        }
        return match bits(w, 11, 4) {
            0 if sz < 3 || q != 0 => Some(Dup),
            1 if sz < 3 || q != 0 => Some(DupGeneral),
            3 if q != 0 => Some(InsertGeneral),
            5 if sz < 2 + q => Some(Smov),
            7 if (size == 3) == (q != 0) || (sz == 3) == (q != 0) => {
                ((sz == 3) == (q != 0)).then_some(Umov)
            }
            _ => None,
        };
    }
    if w & 0xbf20_8c00 == 0x0e00_0800 {
        return (bits(w, 12, 2) != 0 && (q != 0 || size < 3)).then_some(Permute);
    }
    if w & 0xbfe0_8400 == 0x2e00_0000 {
        return (q != 0 || bits(w, 11, 4) < 8).then_some(Extract);
    }
    if w & 0xbfe0_8c00 == 0x0e00_0000 {
        return Some(Table);
    }
    None
}

pub(super) fn execute(c: &mut Cpu, w: u32, kind: Kind) {
    use Kind::*;
    let q = bits(w, 30, 1) != 0;
    let d = bits(w, 0, 5) as usize;
    let n = bits(w, 5, 5) as usize;
    let m = bits(w, 16, 5) as usize;
    let imm5 = m as u32;
    let imm4 = bits(w, 11, 4);
    match kind {
        Table => cpu::sv_tbl(
            c,
            q,
            bits(w, 13, 2) as i32,
            bits(w, 12, 1) != 0,
            d as i32,
            n as i32,
            m as i32,
        ),
        Extract => {
            let shift = imm4 * 8;
            let width = if q { 128 } else { 64 };
            let a = c.vq(n, q);
            let b = c.vq(m, q);
            c.vw(
                d,
                q,
                if shift == 0 {
                    a
                } else {
                    (a >> shift) | (b << (width - shift))
                },
            );
        }
        Permute => {
            let size = bits(w, 22, 2);
            let count = (8 << u32::from(q)) >> size;
            let op = bits(w, 12, 3);
            let part = op >> 2;
            let a = c.v[n];
            let b = c.v[m];
            let mut output = 0;
            for i in 0..count {
                let (source, index) = match op & 3 {
                    1 => {
                        let j = i * 2 + part;
                        if j < count { (a, j) } else { (b, j - count) }
                    }
                    2 => (if i & 1 == 0 { a } else { b }, (i & !1) + part),
                    _ => (if i & 1 == 0 { a } else { b }, part * count / 2 + i / 2),
                };
                lane_set(&mut output, size, i, lane_get(source, size, index));
            }
            c.v[d] = output;
        }
        _ => {
            let size = imm5.trailing_zeros();
            let lane = imm5 >> (size + 1);
            let src = lane_get(c.v[n], size, lane);
            match kind {
                ScalarDup => c.v[d] = src.into(),
                Dup | DupGeneral => {
                    let src = if matches!(kind, DupGeneral) {
                        gpr(c, n)
                    } else {
                        src
                    };
                    let mut dst = 0;
                    for i in 0..(8 << u32::from(q)) >> size {
                        lane_set(&mut dst, size, i, src);
                    }
                    c.v[d] = dst;
                }
                Insert | InsertGeneral => {
                    let src = if matches!(kind, InsertGeneral) {
                        gpr(c, n)
                    } else {
                        lane_get(c.v[n], size, imm4 >> size)
                    };
                    lane_set(&mut c.v[d], size, lane, src);
                }
                Smov => put_gpr(c, d, q, sext(src as u32, 8 << size) as u64),
                Umov => put_gpr(c, d, q, src),
                _ => unreachable!(),
            }
        }
    }
}
