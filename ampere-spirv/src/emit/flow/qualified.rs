//! Exact nested token owners for qualified forward source-table branches.
use super::{
    Inst, Island, IslandBody,
    reconvergence::{barrier, collective, observes_lane_order, token},
};
use crate::{
    blocks::{QualifiedTargets, edges::Edges},
    instruction::Word,
};
use std::collections::BTreeMap;

pub(in crate::emit) fn scopes(
    words: &[Word],
    instructions: &[Inst],
    targets: &QualifiedTargets,
) -> Option<BTreeMap<usize, Island>> {
    let mut tokens = BTreeMap::new();
    let mut bad_bssy = Vec::new();
    for (at, word) in words.iter().enumerate() {
        if word.opcode() == 0x945 {
            if let Some(scope) = token(words, at) {
                tokens.insert(at, scope);
            } else {
                bad_bssy.push(at);
            }
        }
    }
    let mut branches: Vec<_> = instructions
        .iter()
        .enumerate()
        .filter_map(|(at, inst)| {
            if let Inst::Branch { target, .. } = *inst {
                Some((at, target))
            } else {
                None
            }
        })
        .collect();
    branches.extend(targets.edges());
    let edges = Edges::new(branches.iter().copied());
    let mut result = BTreeMap::<usize, Island>::new();
    for (&start, &scope) in tokens.iter().rev() {
        let end = scope.sync + 1;
        // Reject crossing ownership, live-slot reuse, or unproved earlier tokens.
        if bad_bssy.iter().any(|&at| at < start)
            || tokens.range(..start).any(|(_, parent)| {
                parent.sync >= start && (parent.sync <= scope.sync || parent.slot == scope.slot)
            })
            || edges.incoming.query(start + 1..end).outside(start..end)
        {
            continue;
        }
        let mut valid = true;
        let mut has_break = false;
        let mut nested = vec![scope];
        for at in start + 1..scope.sync {
            let word = words[at];
            let instruction = &instructions[at];
            // No operation that can observe a changed active lane set may
            // hide inside the new switch/early-exit scope. Fragment derivatives
            // and helper-sensitive operations remain outside these regions.
            if barrier(instruction, word)
                || collective(instruction)
                || observes_lane_order(instruction, word)
                || !independent(instruction, word)
                || crate::analysis::image_use(word, at as u32).is_some()
                || matches!(
                    instruction,
                    Inst::Ipa { .. }
                        | Inst::Tex { .. }
                        | Inst::TexGrad { .. }
                        | Inst::Fetch { .. }
                        | Inst::Gather { .. }
                        | Inst::QueryLod { .. }
                        | Inst::TexSize { .. }
                )
            {
                valid = false;
                break;
            }
            match word.opcode() {
                0x945 => {
                    let Some(&inner) = tokens.get(&at) else {
                        valid = false;
                        break;
                    };
                    if inner.sync >= nested.last().unwrap().sync
                        || nested.iter().any(|s| s.slot == inner.slot)
                        || edges
                            .incoming
                            .query(at + 1..inner.sync + 1)
                            .outside(at..inner.sync + 1)
                    {
                        valid = false;
                        break;
                    }
                    nested.push(inner);
                }
                0x941 => {
                    if nested.len() <= 1 || nested.last().is_none_or(|inner| inner.sync != at) {
                        valid = false;
                        break;
                    }
                    nested.pop();
                }
                0x942 => {
                    // Only strictly nested inner tokens may be abandoned inside
                    // this lane-independent scope; the outer scope stays live.
                    if word.word(1) != 0
                        || word.word(2) & !0x0780_0000 != 0
                        || !nested[1..].iter().any(|s| s.slot == word.bits(16, 8))
                    {
                        valid = false;
                        break;
                    }
                    has_break = true;
                }
                _ => {}
            }
            let forward = |target: usize| target > at && target <= scope.sync;
            valid &= match *instruction {
                Inst::Branch { target, .. } => {
                    word.opcode() == 0x947 && word.bits(32, 2) <= 1 && forward(target)
                }
                Inst::Indirect { .. } => targets
                    .at(at)
                    .is_some_and(|values| values.iter().copied().all(forward)),
                Inst::Exit { .. } => true,
                Inst::Kill { .. } => false,
                _ => true,
            };
            if !valid {
                break;
            }
        }
        if valid && nested.len() == 1 {
            if has_break {
                result.retain(|&inner_start, _| !(start < inner_start && inner_start < end));
            }
            result.insert(
                start,
                Island {
                    end,
                    body: IslandBody::Forward,
                },
            );
        }
    }
    Some(result)
}

fn independent(instruction: &Inst, word: Word) -> bool {
    match *instruction {
        Inst::Nop => matches!(word.opcode(), 0x918 | 0x91a | 0x941 | 0x942 | 0x945),
        // Edge directions, legal entries and matching token ownership are
        // checked separately. These are never speculative instructions.
        Inst::Branch { .. } | Inst::Indirect { .. } | Inst::Exit { .. } => true,
        Inst::Alu { op, .. } => !matches!(op, crate::decode::Alu::Redux),
        Inst::SetPred { .. }
        | Inst::Sel { .. }
        | Inst::ZeroRegs { .. }
        | Inst::Plop { .. }
        | Inst::Prmt { .. }
        | Inst::P2r { .. }
        | Inst::R2p { .. }
        | Inst::CBufLoad { .. }
        | Inst::Ldc { .. }
        | Inst::Local { .. }
        | Inst::Mem { store: false, .. } => true,
        Inst::Native { .. } => match word.opcode() {
            0x91a => {
                word.word(0) == 0x791a && word.word(2) == 0 && word.word(1) & !0x7fff == 0x8000
            }
            0x381 | 0x981 => matches!(word.bits(77, 4), 0 | 4 | 5),
            // Register arithmetic, predicates, source/constant reads and
            // invocation-private local memory. Unknown effects stay in dispatch.
            0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 | 0x211 | 0x811 | 0xa11 | 0xc11
            | 0x291 | 0x891 | 0x212 | 0x812 | 0xa12 | 0xc12 | 0x292 | 0x892 | 0x224 | 0x424
            | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x225 | 0x625 | 0x825 | 0x227 | 0x827
            | 0xa27 | 0x2a4 | 0x4a4 | 0x8a4 | 0x2a5 | 0x8a5 | 0x209 | 0x809 | 0xa09 | 0xc09
            | 0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 | 0x299 | 0x499 | 0x899 | 0x81c | 0x89c
            | 0x230 | 0x430 | 0x630 | 0x234 | 0x434 | 0x634 | 0x231 | 0x431 | 0x631 | 0x831
            | 0xa31 | 0x232 | 0x832 | 0xa32 | 0x240 | 0x840 | 0xb82 | 0xab9 | 0xabb | 0x387
            | 0x983 | 0x987 => true,
            _ => false,
        },
        _ => false,
    }
}
