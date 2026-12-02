//! Bound native relative returns by their real caller link and callee epilogue.
//! Unknown indirect control still needs instruction-granular dispatch.
use crate::{decode::Inst, instruction::Word};
use std::collections::{BTreeMap, BTreeSet};
mod callee;
mod caller;
mod writes;
pub(crate) use writes::preserves;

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
    let index = callee::Index::new(words, insts);
    let callers = caller::Index::new(words, insts);
    let mut callees = BTreeMap::new();
    for (call, _) in words
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, word)| word.opcode() == 0x944)
    {
        let Inst::Branch { target, .. } = insts[call] else {
            return None;
        };
        if call == 0 {
            return None;
        }
        let link = callers.link(insts, &index.branches.incoming, call)?;
        let proof = (*callees
            .entry((target, link))
            .or_insert_with(|| index.prove(words, insts, target, link)))?;
        returns.insert(proof.returned);
        calls.insert(call, proof);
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
