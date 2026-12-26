//! Offline decoder for AdvSIMD lane copies, permutes and table lookups.
use crate::bits::bits;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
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

pub(crate) fn decode(w: u32) -> Option<Kind> {
    use Kind::*;
    let q = bits(w, 30, 1);
    let op = bits(w, 29, 1);
    let size = bits(w, 22, 2);
    if w & 0xdfe0_8400 == 0x5e00_0400 {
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
            7 if (sz == 3) == (q != 0) => Some(Umov),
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
