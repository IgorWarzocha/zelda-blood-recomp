//! Proven byte-index congruences for CB64 pointer tables. Candidate expansion
//! belongs to the actual queued constant-bank view, never a guest RAM scan.
use super::*;
use crate::instruction::Word;
mod arithmetic;
mod facts;
mod flow;
mod transfer;
use facts::{Indices, Origins};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Congruence {
    stride: u32,
    byte: u32,
}
const UNKNOWN: Congruence = Congruence { stride: 1, byte: 0 };
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Origin {
    bank: u8,
    stride: u32,
    byte: u32,
    producer: usize,
    part: u8,
    path: PointerPath,
    delta: Option<i64>,
}

pub(super) fn roots(words: &[Word], instructions: &[Inst]) -> Vec<IndexedGlobalRoot> {
    if !words.iter().any(|word| {
        matches!(
            word.opcode(),
            0x381 | 0x386 | 0x981 | 0x986 | 0x3a8 | 0x3a9 | 0x9a8 | 0x98e | 0xfae
        )
    }) {
        return Vec::new();
    }
    let mut roots = Vec::new();
    flow::analyze(words, instructions, &mut roots);
    roots.sort_by_key(|r| (r.instruction, r.bank, r.byte, r.stride, r.access, r.path));
    roots.dedup();
    roots
}

fn pair(origins: &[Origins; 256], register: usize) -> Origins {
    let mut result = Origins::default();
    let (Some(lows), Some(highs)) = (origins.get(register), origins.get(register + 1)) else {
        return result;
    };
    for &low in &lows.0 {
        for &high in &highs.0 {
            if low.part == 0
                && high.part == 1
                && low.bank == high.bank
                && low.stride == high.stride
                && low.byte == high.byte
                && low.path == high.path
                && low.producer == high.producer
            {
                result.insert(Origin {
                    delta: if low.delta == high.delta {
                        low.delta
                    } else {
                        None
                    },
                    ..low
                });
            }
        }
    }
    result
}
