//! Bound native relative returns by their real caller link and callee epilogue.
//! Unknown indirect control still needs instruction-granular dispatch.
use crate::{decode::Inst, instruction::Word};
use std::collections::{BTreeMap, BTreeSet};
mod callee;
mod caller;
mod writes;
pub(crate) use writes::{preserves, preserves_upred, preserves_ur};

#[derive(Clone, Copy)]
pub(crate) struct Call {
    pub target: usize,
    pub returned: usize,
}

pub(crate) fn calls(words: &[Word], insts: &[Inst]) -> Option<BTreeMap<usize, Call>> {
    if words.len() != insts.len() {
        return None;
    }
    if !insts
        .iter()
        .any(|inst| matches!(inst, Inst::Indirect { .. }))
    {
        return Some(BTreeMap::new());
    }
    let mut returns = BTreeSet::new();
    let mut calls = BTreeMap::new();
    let mut skipped_noncalls = Vec::new();
    let index = callee::Index::new(words, insts);
    let callers = caller::Index::new(words, insts);
    let mut callees = BTreeMap::new();
    for (call, word) in words
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, word)| word.opcode() == 0x944)
    {
        let Inst::Branch { target, .. } = insts[call] else {
            return None;
        };
        // Bare CALL.REL.NOINC pushes no return address; NVCC also emits it as
        // a predicated direct jump to EXIT with no caller link register.
        let bare_noinc = word.word(0) & !0xf000 == 0x944 && word.word(2) & !0x3_ffff == 0x03c0_0000;
        if call == 0 {
            if bare_noinc {
                skipped_noncalls.push((call, target));
                continue;
            }
            return None;
        }
        let Some(link) = callers.link(insts, &index.branches.incoming, call) else {
            if bare_noinc {
                skipped_noncalls.push((call, target));
                continue;
            }
            return None;
        };
        let proof = (*callees
            .entry((target, link))
            .or_insert_with(|| index.prove(words, insts, target, link)))?;
        returns.insert(proof.returned);
        calls.insert(call, proof);
    }
    if skipped_noncalls.iter().any(|&(at, target)| {
        calls.values().any(|proof| {
            (proof.target..=proof.returned).contains(&target)
                || (proof.target..=proof.returned).contains(&at)
        })
    }) {
        return None;
    }
    if insts
        .iter()
        .enumerate()
        .any(|(at, inst)| matches!(inst, Inst::Indirect { .. }) && !returns.contains(&at))
    {
        return None;
    }
    Some(calls)
}

fn relative(word: Word) -> i64 {
    let raw = u64::from(word.word(1)) | ((u64::from(word.word(2)) & 0x3ffff) << 32);
    ((raw << 14) as i64) >> 14
}
