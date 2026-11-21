//! Positive effect proofs for changing loop joins and continuation points.
use crate::{
    decode::{Alu, Inst, Operand, Val},
    instruction::Word,
};

pub(super) fn scalar_tail(instruction: &Inst) -> bool {
    match *instruction {
        // There is no general mask equivalence proof across a changed loop
        // join. Admit only operations with no inter-lane dependencies here.
        Inst::Native { word, .. } => match word.opcode() {
            0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 // IADD3
            | 0x209 | 0x809 | 0xa09 | 0xc09 // FMNMX
            | 0x81c | 0x89c // PLOP3
            => true,
            // Explicit level (not a quad derivative).
            0xb60 | 0xf60 | 0x361 => matches!(word.bits(87, 3), 1 | 3 | 7),
            _ => false,
        },
        Inst::Alu { op, .. } => !matches!(op, Alu::Redux),
        Inst::Nop
        | Inst::ZeroRegs { .. }
        | Inst::SetPred { .. }
        | Inst::Sel { .. }
        | Inst::Plop { .. }
        | Inst::Prmt { .. }
        | Inst::P2r { .. }
        | Inst::R2p { .. }
        | Inst::Branch { .. } => true,
        _ => false,
    }
}

fn private_operand(operand: Operand) -> bool {
    matches!(
        operand.val,
        Val::Reg(_) | Val::Ur(_) | Val::Imm(_) | Val::CBuf { bank: 1, .. }
    )
}

pub(super) fn independent_iteration(instruction: &Inst, word: Word) -> bool {
    match *instruction {
        // Decode intentionally erases several native token operations into
        // Nop. They are not permission to change reconvergence or scheduling.
        Inst::Nop => word.opcode() == 0x918,
        Inst::Branch { .. } => word.opcode() == 0x947,
        Inst::Alu { a, b, c, .. } => {
            scalar_tail(instruction) && [a, b, c].into_iter().all(private_operand)
        }
        Inst::SetPred { a, b, .. } | Inst::Sel { a, b, .. } => {
            private_operand(a) && private_operand(b)
        }
        // Source C1 is immutable, as in ConstantTargets' closed-entry proof.
        // Other constant banks can name guest storage; they are not admitted
        // merely because the instruction calls them constants.
        Inst::CBufLoad { bank: 1, .. }
        | Inst::Ldc {
            bank: 1,
            flat: false,
            ..
        } => true,
        Inst::Local { .. } => true,
        Inst::Native { word, .. } => matches!(
            word.opcode(),
            0x210 | 0x810 | 0x290 | 0x890 // register/immediate IADD3
            | 0x209 | 0x809 // register/immediate FMNMX
            | 0x81c | 0x89c // PLOP3
        ),
        Inst::ZeroRegs { .. }
        | Inst::Plop { .. }
        | Inst::Prmt { .. }
        | Inst::P2r { .. }
        | Inst::R2p { .. } => true,
        // No shared/global memory, texture/image access, derivative, collective,
        // uniform-register election, call, return, barrier or unknown effect.
        _ => false,
    }
}
