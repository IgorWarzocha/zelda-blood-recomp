//! Prove the caller's link survives straight-line argument preparation.
use crate::{
    decode::{Dest, Inst},
    instruction::Word,
};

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

fn preserves(inst: &Inst, link: u8) -> bool {
    match *inst {
        Inst::Alu { dest, .. } | Inst::Sel { dest, .. } | Inst::Special { dest, .. } => {
            match dest {
                Dest::Reg(register) => register != link,
                Dest::Ur(_) => true,
            }
        }
        Inst::P2r { dest, uniform, .. } => uniform || dest != link,
        Inst::Nop | Inst::SetPred { .. } | Inst::Plop { .. } => true,
        _ => false,
    }
}
