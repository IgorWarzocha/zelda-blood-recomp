//! Prove the caller's link survives straight-line argument preparation.
use super::writes::preserves;
use crate::{decode::Inst, instruction::Word};

pub(super) fn link(words: &[Word], insts: &[Inst], call: usize) -> Option<u8> {
    for at in (0..call).rev() {
        let word = words[at];
        let register = word.bits(16, 8) as u8;
        if word.opcode() == 0x802
            && word.predicate() == 7
            && word.bits(72, 4) == 15
            && register != 255
            && word.word(1) as usize == (call + 1) * 16
        {
            if !insts[at + 1..call]
                .iter()
                .all(|inst| preserves(inst, register))
            {
                return None;
            }
            // The MOV must dominate the call, not merely precede it in storage.
            if insts.iter().any(|inst| {
                matches!(inst,
                    Inst::Branch { target, .. } if *target > at && *target <= call
                )
            }) {
                return None;
            }
            return Some(register);
        }
        if !preserves(&insts[at], 255) {
            return None;
        }
    }
    None
}
