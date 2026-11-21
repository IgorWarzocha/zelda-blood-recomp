//! A register-only right arm shared by early exits from the left arm.
use super::*;
use crate::decode::{Alu, Dest, Operand, Val};

#[derive(Clone, Copy)]
pub(super) struct ScalarTail {
    pub jump: usize,
    pub start: usize,
    pub end: usize,
}

impl ScalarTail {
    pub(super) fn prove(
        control: &Control<'_>,
        edges: &BTreeMap<usize, Vec<usize>>,
        index: &Edges,
        split: usize,
        start: usize,
        end: usize,
    ) -> Option<Self> {
        if index.incoming.query(start + 1..end).outside(start..end)
            || control.calls.range(start..end).next().is_some()
            || control.islands.range(start..end).next().is_some()
            || (start..end).any(|at| {
                !scalar(&control.instructions[at], control.words[at])
                    || !edges
                        .get(&at)
                        .is_some_and(|next| next.as_slice() == [at + 1])
            })
        {
            return None;
        }
        let entries = edges
            .range(split + 1..start - 1)
            .filter(|(_, targets)| targets.contains(&start))
            .count();
        // Static tail copies may grow at most by this original interval's
        // instruction count. Never multiply two unbounded source dimensions.
        if entries == 0 || (end - start).checked_mul(entries)? > end - split {
            return None;
        }
        Some(Self {
            jump: start - 1,
            start,
            end,
        })
    }
}

fn register(operand: Operand) -> bool {
    matches!(operand.val, Val::Reg(_) | Val::Ur(_) | Val::Imm(_))
}

fn scalar(instruction: &Inst, word: crate::instruction::Word) -> bool {
    match *instruction {
        Inst::Alu {
            dest: Dest::Reg(_),
            op,
            a,
            b,
            c,
            ..
        } => !matches!(op, Alu::Redux) && [a, b, c].into_iter().all(register),
        Inst::SetPred {
            uniform: false,
            a,
            b,
            ..
        }
        | Inst::Sel {
            dest: Dest::Reg(_),
            a,
            b,
            ..
        } => register(a) && register(b),
        Inst::Nop => word.opcode() == 0x918,
        // No memory or constant reads, uniform-register writes, tokens,
        // branches, derivatives, collectives or unknown native operations.
        _ => false,
    }
}
