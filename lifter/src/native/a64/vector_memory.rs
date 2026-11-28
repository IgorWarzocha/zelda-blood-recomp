//! The original structure decoder lends access width, order and lane layout.
use super::{bits::sext, common::*, ir::*, ops::Op};
use crate::runtime::vector_memory::{Kind, decode};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum Layout {
    Contiguous { registers: u8 },
    Interleaved { size: u8, registers: u8 },
    Lane { size: u8, registers: u8, index: u8 },
    Replicate { size: u8, registers: u8 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Plan {
    pub(in crate::native) layout: Layout,
    pub load: bool,
    pub wide: bool,
    pub first: u8,
}

impl Plan {
    pub(in crate::native) fn registers(self) -> impl Iterator<Item = u8> {
        let count = match self.layout {
            Layout::Contiguous { registers }
            | Layout::Interleaved { registers, .. }
            | Layout::Lane { registers, .. }
            | Layout::Replicate { registers, .. } => registers,
        };
        (0..count).map(move |i| (self.first + i) & 31)
    }

    pub(in crate::native) fn fields(self) -> impl Iterator<Item = (u8, bool)> {
        self.registers().flat_map(move |reg| {
            [false, true].into_iter().filter_map(move |hi| {
                let used = match self.layout {
                    Layout::Lane { size, index, .. } => hi == ((u16::from(index) << size) >= 8),
                    _ => !hi || self.load || self.wide,
                };
                used.then_some((reg, hi))
            })
        })
    }

    pub(in crate::native) fn full_transfer(self) -> bool {
        self.wide && !matches!(self.layout, Layout::Lane { .. })
    }
}

pub(in crate::native) fn lift(pc: u64, word: u32) -> Option<Insn> {
    let wide = field(word, 30, 1) != 0;
    let width = if wide { 16 } else { 8 };
    let (layout, bytes) = match decode(word)? {
        Kind::Multiple {
            elements: 1,
            repeat,
            ..
        } => (
            Layout::Contiguous {
                registers: repeat as u8,
            },
            width * repeat as u64,
        ),
        Kind::Multiple {
            size,
            elements,
            repeat: 1,
        } => (
            Layout::Interleaved {
                size: size as u8,
                registers: elements as u8,
            },
            width * elements as u64,
        ),
        Kind::Single {
            size,
            elements,
            index,
        } => (
            Layout::Lane {
                size: size as u8,
                registers: elements as u8,
                index: index as u8,
            },
            (elements as u64) << size,
        ),
        Kind::Replicate { size, elements } => (
            Layout::Replicate {
                size: size as u8,
                registers: elements as u8,
            },
            (elements as u64) << size,
        ),
        _ => return None,
    };
    let n = field(word, 5, 5);
    let writeback = field(word, 23, 1) != 0;
    let mut stmts = vec![
        Stmt::Let(0, rsp(n)),
        Stmt::VectorMemory {
            plan: Plan {
                layout,
                wide,
                load: field(word, 22, 1) != 0,
                first: field(word, 0, 5) as u8,
            },
            address: t(0),
        },
    ];
    if writeback {
        let m = field(word, 16, 5);
        let increment = if m == 31 { c(bytes) } else { rz(m) };
        wsp(&mut stmts, n, op2(Op::Add, t(0), increment));
    }
    Some(Insn {
        addr: pc,
        word,
        stmts,
    })
}

// Adapted from Kirikae 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../../LICENSE-Kirikae.
fn load_v(out: &mut Vec<Stmt>, rt: u32, bytes: u8, addr: Expr) {
    if bytes == 16 {
        out.push(Stmt::SetV {
            reg: rt as u8,
            hi: false,
            value: load(8, addr.clone()),
        });
        out.push(Stmt::SetV {
            reg: rt as u8,
            hi: true,
            value: load(8, op2(Op::Add, addr, c(8))),
        });
    } else {
        out.push(Stmt::SetV {
            reg: rt as u8,
            hi: false,
            value: load(bytes, addr),
        });
        out.push(Stmt::SetV {
            reg: rt as u8,
            hi: true,
            value: c(0),
        });
    }
}

fn store_v(out: &mut Vec<Stmt>, rt: u32, bytes: u8, addr: Expr) {
    if bytes == 16 {
        out.push(Stmt::Store {
            size: 8,
            addr: addr.clone(),
            value: vlo(rt),
        });
        out.push(Stmt::Store {
            size: 8,
            addr: op2(Op::Add, addr, c(8)),
            value: vhi(rt),
        });
    } else {
        out.push(Stmt::Store {
            size: bytes,
            addr,
            value: vlo(rt),
        });
    }
}

pub(super) fn load_store_simd(pc: u64, w: u32) -> Option<Vec<Stmt>> {
    let rt = field(w, 0, 5);
    let rn = field(w, 5, 5);
    let size = field(w, 30, 2);

    if field(w, 24, 6) == 0b011100 {
        if size == 3 {
            return None;
        }
        let bytes = 4u8 << size;
        let addr = pc.wrapping_add(sext((field(w, 5, 19) as u64) << 2, 21));
        let mut out = Vec::new();
        load_v(&mut out, rt, bytes, c(addr));
        return Some(out);
    }

    if field(w, 27, 3) == 0b101 {
        let opc = field(w, 30, 2);
        if opc == 3 {
            return None;
        }
        let bytes = 4u8 << opc;
        let idx = field(w, 23, 2);
        let l = field(w, 22, 1) == 1;
        let rt2 = field(w, 10, 5);
        let offset = sext(field(w, 15, 7) as u64, 7).wrapping_mul(bytes as u64);
        let base = rsp(rn);
        let addr = if idx == 1 {
            base.clone()
        } else {
            op2(Op::Add, base.clone(), c(offset))
        };
        let writeback = matches!(idx, 1 | 3).then(|| op2(Op::Add, base, c(offset)));
        let second = op2(Op::Add, t(0), c(bytes as u64));
        let mut out = vec![Stmt::Let(0, addr)];
        if l {
            load_v(&mut out, rt, bytes, t(0));
            load_v(&mut out, rt2, bytes, second);
        } else {
            store_v(&mut out, rt, bytes, t(0));
            store_v(&mut out, rt2, bytes, second);
        }
        if let Some(wb) = writeback {
            wsp(&mut out, rn, wb);
        }
        return Some(out);
    }

    let opc = field(w, 22, 2);
    let is_load = opc & 1 == 1;
    let bytes = match (size, opc >> 1) {
        (s, 0) => 1u8 << s,
        (0, 1) => 16,
        _ => return None,
    };
    let shift = bytes.trailing_zeros();
    let (addr, writeback) = if field(w, 24, 6) == 0b111101 {
        (
            op2(Op::Add, rsp(rn), c((field(w, 10, 12) as u64) << shift)),
            None,
        )
    } else if field(w, 24, 6) == 0b111100 && field(w, 21, 1) == 0 {
        let imm = sext(field(w, 12, 9) as u64, 9);
        let base = rsp(rn);
        let with_imm = op2(Op::Add, base.clone(), c(imm));
        match field(w, 10, 2) {
            1 => (base, Some(with_imm)),
            3 => (with_imm.clone(), Some(with_imm)),
            0 => (with_imm, None),
            _ => return None,
        }
    } else if field(w, 24, 6) == 0b111100 && field(w, 10, 2) == 0b10 {
        let option = field(w, 13, 3);
        if option & 0b010 == 0 {
            return None;
        }
        let s = if field(w, 12, 1) == 1 { shift } else { 0 };
        (
            op2(Op::Add, rsp(rn), extended(rz(field(w, 16, 5)), option, s)),
            None,
        )
    } else {
        return None;
    };
    let mut out = vec![Stmt::Let(0, addr)];
    if is_load {
        load_v(&mut out, rt, bytes, t(0));
    } else {
        store_v(&mut out, rt, bytes, t(0));
    }
    if let Some(wb) = writeback {
        wsp(&mut out, rn, wb);
    }
    Some(out)
}
