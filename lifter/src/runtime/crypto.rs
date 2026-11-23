//! CRC and the AES/SHA instruction forms delegated to typed Rust CPU helpers.
use super::{gpr, put_gpr};
use crate::bits::bits;
use cpu::Cpu;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Crc,
    Aes(i32),
    Sha1(i32),
    Sha256(bool),
    ShaMisc(i32, bool),
}

pub(super) fn decode(w: u32) -> Option<Kind> {
    if w & 0x7fe0_e000 == 0x1ac0_4000 {
        return ((bits(w, 10, 2) == 3) == (w >> 31 != 0)).then_some(Kind::Crc);
    }
    if bits(w, 22, 2) != 0 {
        return None;
    }
    let op0 = bits(w, 28, 4);
    let op1 = bits(w, 23, 2);
    let op2 = bits(w, 19, 4);
    let op3 = bits(w, 10, 9);
    if op1 & 2 != 0 || w & 0x0e00_0000 != 0x0e00_0000 {
        return None;
    }
    let opc = bits(w, 12, 5) as i32;
    if op2 & 7 == 5 && op3 & 0b110000011 == 2 {
        return match (op0, opc) {
            (4, 4..=7) => Some(Kind::Aes(opc - 4)),
            (5, 0) => Some(Kind::ShaMisc(4, false)),
            (5, 1 | 2) => Some(Kind::ShaMisc(opc, false)),
            _ => None,
        };
    }
    if op0 == 5 && op2 & 4 == 0 && op3 & 0b000100011 == 0 {
        return Some(match opc & 7 {
            0..=2 => Kind::Sha1(opc & 7),
            3 => Kind::ShaMisc(0, true),
            4 | 5 => Kind::Sha256(opc & 7 == 4),
            6 => Kind::ShaMisc(3, true),
            _ => return None,
        });
    }
    None
}

pub(super) fn execute(c: &mut Cpu, w: u32, kind: Kind) {
    let (d, n, m) = (
        bits(w, 0, 5) as i32,
        bits(w, 5, 5) as i32,
        bits(w, 16, 5) as i32,
    );
    match kind {
        Kind::Crc => {
            let f = if bits(w, 12, 1) == 0 {
                cpu::crc32
            } else {
                cpu::crc32c
            };
            let v = f(
                gpr(c, n as usize) as u32,
                gpr(c, m as usize),
                1 << bits(w, 10, 2),
            );
            put_gpr(c, d as usize, false, v.into());
        }
        Kind::Aes(op) => cpu::sv_aes(c, op, d, n),
        Kind::Sha1(op) => cpu::sv_sha1hash(c, op, d, n, m),
        Kind::Sha256(part) => cpu::sv_sha256hash(c, part, d, n, m),
        Kind::ShaMisc(op, three) => cpu::sv_sha_misc(c, op, d, n, if three { m } else { 0 }),
    }
}
