//! Offline decoder for atomic guest exclusive instructions delegated to `cg_guest_cpu_op`.
use crate::bits::bits;

pub(super) fn matches(w: u32) -> bool {
    if w & 0x3f00_0000 != 0x0800_0000 {
        return false;
    }
    let size = bits(w, 30, 2);
    let ordered = bits(w, 23, 1) != 0;
    let load = bits(w, 22, 1) != 0;
    let pair = bits(w, 21, 1) != 0;
    let rs = bits(w, 16, 5);
    let rt2 = bits(w, 10, 5);
    let rt = bits(w, 0, 5);
    if pair {
        if ordered {
            return rt2 == 31;
        }
        if size >= 2 {
            return !load || rs == 31;
        }
        return rt2 == 31 && (rs | rt) & 1 == 0;
    }
    rt2 == 31 && (!(load || ordered) || rs == 31)
}
