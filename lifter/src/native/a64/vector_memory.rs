//! The original structure decoder lends access width, order and lane layout.
use super::{common::*, ir::*, ops::Op};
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
