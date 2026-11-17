//! Proven byte-index congruences for CB64 pointer tables. Candidate expansion
//! belongs to the actual queued constant-bank view, never a guest RAM scan.
use super::*;
use crate::instruction::Word;
mod arithmetic;
mod banks;
mod congruences;
pub(super) mod consumer;
mod facts;
mod flow;
mod scalars;
mod transfer;
use banks::Bank;
use congruences::Indices;
use facts::Origins;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Congruence {
    stride: u32,
    byte: u32,
}
const UNKNOWN: Congruence = Congruence { stride: 1, byte: 0 };
#[derive(Clone, Debug, PartialEq, Eq)]
struct Origin {
    bank: u8,
    stride: u32,
    byte: u32,
    producer: usize,
    part: u8,
    path: PointerPath,
    delta: Option<GlobalDisplacement>,
}

pub(super) fn roots(
    words: &[Word],
    instructions: &[Inst],
    dispatch: &crate::blocks::Plan,
    calls: Option<&BTreeMap<usize, crate::blocks::Call>>,
) -> (
    Vec<IndexedGlobalRoot>,
    u32,
    Vec<u32>,
    Vec<ImageHandleSource>,
) {
    let image_handles = words.iter().any(|word| {
        super::image_use(*word, 0)
            .is_some_and(|image| matches!(image.handle, ImageHandle::Register { .. }))
    });
    if !image_handles
        && !instructions
            .iter()
            .any(|inst| matches!(inst, Inst::Mem { .. } | Inst::Atom { .. }))
        && !words.iter().any(|word| {
            matches!(
                word.opcode(),
                0x381 | 0x386 | 0x981 | 0x986 | 0x3a8 | 0x3a9 | 0x9a8 | 0x98e | 0xfae
            )
        })
    {
        return (Vec::new(), 0, Vec::new(), Vec::new());
    }
    let consumer::Facts {
        mut roots,
        unresolved,
        covered,
        image_handles,
    } = flow::analyze(words, instructions, dispatch, calls);
    roots.sort_by_key(|r| (r.instruction, r.bank, r.byte, r.stride, r.access, r.path));
    roots.dedup();
    (roots, unresolved, covered, image_handles)
}

fn pair(origins: &Bank<Origins>, register: usize) -> Origins {
    let mut result = Origins::empty();
    let (Some(lows), Some(highs)) = (origins.get(register), origins.get(register + 1)) else {
        return Origins::default();
    };
    // Multiple independently joined halves do not prove their correlation.
    result.1 = lows.1 || highs.1 || lows.0.len() != 1 || highs.0.len() != 1;
    for low in &lows.0 {
        for high in &highs.0 {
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
                        low.delta.clone()
                    } else {
                        None
                    },
                    ..low.clone()
                });
            }
        }
    }
    result.1 |= result.0.is_empty();
    result
}
