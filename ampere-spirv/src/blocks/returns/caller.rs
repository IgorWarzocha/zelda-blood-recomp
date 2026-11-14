//! Prove the caller's link survives straight-line argument preparation.
use super::writes::preserves;
use crate::{blocks::edges::Ranges, decode::Inst, instruction::Word};
use std::collections::BTreeMap;

pub(super) struct Index {
    links: BTreeMap<usize, Vec<(usize, u8)>>,
    barrier_before: Vec<Option<usize>>,
}

impl Index {
    pub(super) fn new(words: &[Word], insts: &[Inst]) -> Self {
        let mut links = BTreeMap::<usize, Vec<(usize, u8)>>::new();
        let mut barrier_before = Vec::with_capacity(insts.len());
        let mut barrier = None;
        for (at, &word) in words.iter().enumerate() {
            barrier_before.push(barrier);
            let register = word.bits(16, 8) as u8;
            if word.opcode() == 0x802
                && word.predicate() == 7
                && word.bits(72, 4) == 15
                && register != 255
            {
                links
                    .entry(word.word(1) as usize)
                    .or_default()
                    .push((at, register));
            }
            if !preserves(&insts[at], 255) {
                barrier = Some(at);
            }
        }
        Self {
            links,
            barrier_before,
        }
    }

    pub(super) fn link(&self, insts: &[Inst], entries: &Ranges, call: usize) -> Option<u8> {
        let candidates = self.links.get(&((call + 1) * 16))?;
        let position = candidates
            .partition_point(|&(at, _)| at < call)
            .checked_sub(1)?;
        let (at, register) = candidates[position];
        if self.barrier_before[call].is_some_and(|barrier| barrier > at)
            || !insts[at + 1..call]
                .iter()
                .all(|inst| preserves(inst, register))
        {
            return None;
        }
        // The MOV must dominate the call, not merely precede it in storage.
        if entries.query(at + 1..call + 1).any() {
            return None;
        }
        Some(register)
    }
}
