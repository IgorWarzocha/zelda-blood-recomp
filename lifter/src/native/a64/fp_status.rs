//! Typed FP compares and saturating FP-to-integer conversions.
use super::ir::{Insn, Stmt};
use crate::{
    bits::bits,
    runtime::{float, vector_fp_misc},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Compare {
    pub n: u8,
    pub m: Option<u8>,
    pub wide: bool,
    pub conditional: Option<(u8, u8)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Destination {
    General(u8),
    Vector(u8),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ToInt {
    pub source: u8,
    pub source_wide: bool,
    pub wide: bool,
    pub unsigned: bool,
    pub count: u8,
    pub fraction: u8,
    pub round: u8,
    pub destination: Destination,
}

impl ToInt {
    pub(in crate::native) fn uses_high(self) -> bool {
        self.count == if self.source_wide { 2 } else { 4 }
    }
}

pub(in crate::native) fn lift(pc: u64, word: u32, scalar: bool) -> Option<Insn> {
    let n = bits(word, 5, 5) as u8;
    let m = bits(word, 16, 5) as u8;
    let fp64 = bits(word, 22, 1) != 0;
    let stmt = if scalar {
        let kind = float::decode(word)?;
        match kind {
            float::Kind::Compare | float::Kind::CompareIf => {
                let is_cond = matches!(kind, float::Kind::CompareIf);
                let compares_zero = !is_cond && word & 8 != 0;
                let cc = bits(word, 12, 4) as u8;
                Stmt::FpCompare(Compare {
                    n,
                    m: (!compares_zero).then_some(m),
                    wide: fp64,
                    conditional: (is_cond && cc < 14).then_some((cc, (word & 15) as u8)),
                })
            }
            float::Kind::FpToInt(fraction, round @ 0..=3) => {
                let d = (word & 31) as u8;
                let plan = ToInt {
                    source: n,
                    source_wide: fp64,
                    wide: word >> 31 != 0,
                    unsigned: word & (1 << 16) != 0,
                    count: 1,
                    round: round as u8,
                    fraction: fraction as u8,
                    destination: Destination::General(d),
                };
                Stmt::FpToInt(plan)
            }
            _ => return None,
        }
    } else {
        let p = vector_fp_misc::decode(word)?;
        let vector_fp_misc::Kind::FpToInt(round @ 0..=3) = p.kind else {
            return None;
        };
        let count = if p.scalar {
            1
        } else {
            (8 << u32::from(p.q)) >> p.size
        };
        Stmt::FpToInt(ToInt {
            source: n,
            source_wide: fp64,
            wide: fp64,
            unsigned: p.unsigned,
            count: count as u8,
            fraction: 0,
            round: round as u8,
            destination: Destination::Vector((word & 31) as u8),
        })
    };
    Some(Insn {
        addr: pc,
        word,
        stmts: vec![stmt],
    })
}
