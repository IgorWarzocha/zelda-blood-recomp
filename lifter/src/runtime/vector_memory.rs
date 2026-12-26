//! Offline decoder for AdvSIMD structure load/store instructions.
use crate::bits::bits;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Multiple {
        size: i32,
        elements: i32,
        repeat: i32,
    },
    Single {
        size: i32,
        elements: i32,
        index: i32,
    },
    Replicate {
        size: i32,
        elements: i32,
    },
}

pub(crate) fn decode(w: u32) -> Option<Kind> {
    if w & 0xbe00_0000 != 0x0c00_0000 || bits(w, 23, 1) == 0 && bits(w, 16, 5) != 0 {
        return None;
    }
    let q = bits(w, 30, 1) as i32;
    let size = bits(w, 10, 2) as i32;
    let r = bits(w, 21, 1) as i32;
    if bits(w, 24, 1) == 0 {
        let (elements, repeat) = match bits(w, 12, 4) {
            0 => (4, 1),
            2 => (1, 4),
            4 => (3, 1),
            6 => (1, 3),
            7 => (1, 1),
            8 => (2, 1),
            10 => (1, 2),
            _ => return None,
        };
        return (r == 0 && (size != 3 || q != 0 || elements == 1)).then_some(Kind::Multiple {
            size,
            elements,
            repeat,
        });
    }
    let op = bits(w, 13, 3) as i32;
    let s = bits(w, 12, 1) as i32;
    let scale = op >> 1;
    let elements = ((op & 1) << 1 | r) + 1;
    let (size, index) = match scale {
        0 => (0, (q << 3) | (s << 2) | size),
        1 if size & 1 == 0 => (1, (q << 2) | (s << 1) | (size >> 1)),
        2 if size == 0 => (2, (q << 1) | s),
        2 if size == 1 && s == 0 => (3, q),
        3 if s == 0 && bits(w, 22, 1) != 0 => return Some(Kind::Replicate { size, elements }),
        _ => return None,
    };
    Some(Kind::Single {
        size,
        elements,
        index,
    })
}
