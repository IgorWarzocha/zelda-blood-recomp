//! Structure accesses use the owning Rust CPU helpers on the actual mapped
//! guest address, with the address captured before any access/writeback.
use super::{base, gpr, put_base};
use crate::bits::bits;
use cpu::Cpu;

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

pub(super) unsafe fn execute(c: &mut Cpu, w: u32, kind: Kind) {
    let n = bits(w, 5, 5) as usize;
    let address = base(c, n);
    let t = bits(w, 0, 5) as i32;
    let q = bits(w, 30, 1) as i32;
    let load = bits(w, 22, 1) != 0;
    let total = unsafe {
        match kind {
            Kind::Multiple {
                size,
                elements,
                repeat,
            } => {
                if elements == 1 {
                    let step = 8 << q;
                    for i in 0..repeat {
                        let dst = (t + i) as usize & 31;
                        let a = address.wrapping_add((step * i) as u64);
                        if load {
                            c.v[dst] = if q != 0 {
                                cpu::ld128(a)
                            } else {
                                cpu::ld64(a).into()
                            };
                        } else if q != 0 {
                            cpu::st128(a, c.v[dst]);
                        } else {
                            cpu::st64(a, c.v[dst] as u64);
                        }
                    }
                } else if load {
                    cpu::sl_ldm(c, q, size, elements, repeat, t, address);
                } else {
                    cpu::sl_stm(c, q, size, elements, repeat, t, address);
                }
                (8 << q) * elements * repeat
            }
            Kind::Single {
                size,
                elements,
                index,
            } => {
                if load {
                    cpu::sl_lds(c, size, elements, index, t, address);
                } else {
                    cpu::sl_sts(c, size, elements, index, t, address);
                }
                elements << size
            }
            Kind::Replicate { size, elements } => {
                cpu::sl_ldr(c, q, size, elements, t, address);
                elements << size
            }
        }
    };
    if bits(w, 23, 1) != 0 {
        let m = bits(w, 16, 5) as usize;
        let offset = if m == 31 { total as u64 } else { gpr(c, m) };
        put_base(c, n, address.wrapping_add(offset));
    }
}
