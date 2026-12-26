//! Offline decoder for CRC and AES/SHA instructions delegated to `cg_guest_cpu_op`.
use crate::bits::bits;

pub(super) fn matches(w: u32) -> bool {
    if w & 0x7fe0_e000 == 0x1ac0_4000 {
        return (bits(w, 10, 2) == 3) == (w >> 31 != 0);
    }
    if bits(w, 22, 2) != 0 {
        return false;
    }
    let op0 = bits(w, 28, 4);
    let op1 = bits(w, 23, 2);
    let op2 = bits(w, 19, 4);
    let op3 = bits(w, 10, 9);
    if op1 & 2 != 0 || w & 0x0e00_0000 != 0x0e00_0000 {
        return false;
    }
    let opc = bits(w, 12, 5) as i32;
    if op2 & 7 == 5 && op3 & 0b110000011 == 2 {
        return matches!((op0, opc), (4, 4..=7) | (5, 0..=2));
    }
    op0 == 5 && op2 & 4 == 0 && op3 & 0b000100011 == 0 && (opc & 7) <= 6
}
