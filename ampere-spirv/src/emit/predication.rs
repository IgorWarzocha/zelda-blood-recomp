//! One execution mask for a straight region whose guard cannot change.
use super::*;

pub(super) fn same_guard(a: Guard, b: Guard) -> bool {
    a.slot == b.slot && a.negate == b.negate && a.uniform == b.uniform
}

// Keep this boundary local to emission. Unknown native operations and every
// predicate writer end the region. Collectives and fences retain their original
// reconvergence points even when their architectural predicate writes are dead.
pub(super) fn straight(instruction: &Inst) -> bool {
    match instruction {
        Inst::Native { word, .. } => matches!(
            word.opcode(),
            0x209
                | 0x809
                | 0xa09
                | 0xc09
                | 0x219
                | 0x419
                | 0x819
                | 0xa19
                | 0xc19
                | 0x899
                | 0x299
                | 0x499
                | 0xb82
                | 0xab9
                | 0xabb
                | 0x381
                | 0x981
                | 0x386
                | 0x986
                | 0x98e
                | 0x9a8
                | 0x3a8
                | 0x3a9
                | 0xf8c
                | 0x38c
                | 0x38d
                | 0x387
                | 0x983
                | 0x987
                | 0x388
                | 0x984
                | 0x988
                | 0x230
                | 0x430
                | 0x630
                | 0x231
                | 0x431
                | 0x631
                | 0x831
                | 0xa31
                | 0x232
                | 0x832
                | 0xa32
                | 0x240
                | 0x840
        ),
        Inst::Alu { op: Alu::Redux, .. } => false,
        Inst::ZeroRegs { .. }
        | Inst::Alu { .. }
        | Inst::Sel { .. }
        | Inst::Mem { .. }
        | Inst::Ipa { .. }
        | Inst::AttrLoad { .. }
        | Inst::AttrStore { .. }
        | Inst::Ldc { .. }
        | Inst::CBufLoad { .. }
        | Inst::Atom { .. }
        | Inst::Swz { .. }
        | Inst::Prmt { .. }
        | Inst::P2r { .. }
        | Inst::Local { .. }
        | Inst::Special { .. } => true,
        _ => false,
    }
}

impl Gen {
    pub(super) fn guest_span(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        mut index: usize,
        end: usize,
    ) -> Result<(), Error> {
        while index < end {
            index += self.guest_sequence(guest, instructions, index, end - index)?;
        }
        Ok(())
    }

    pub(super) fn guest_sequence(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        index: usize,
        available: usize,
    ) -> Result<usize, Error> {
        let mut first = instructions[index];
        let guard = first.take_guard();
        if guard.is_always() || !straight(&first) {
            return self.guest_instruction(guest, instructions, index, available);
        }
        let mut count = 0;
        for site in index..index + available {
            let mut instruction = instructions[site];
            if self.shared_load_barrier.contains(&site)
                || self.shared_branch_barrier.contains(&site)
                || !same_guard(guard, instruction.take_guard())
                || !straight(&instruction)
            {
                break;
            }
            count += 1;
        }
        if count < 2
            || (!guard.uniform
                && count == 2
                && control::branchless_pair_eligible(&instructions[index])
                && control::branchless_pair_eligible(&instructions[index + 1]))
        {
            return self.guest_instruction(guest, instructions, index, available);
        }
        let condition = self.guard(guard);
        let body = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(condition, body, merge);
        self.module.label_id(body);
        self.guard_region = Some(guard);
        let mut at = index;
        while at < index + count {
            at += self.guest_instruction(guest, instructions, at, index + count - at)?;
        }
        self.guard_region = None;
        self.module.branch(merge);
        self.module.label_id(merge);
        Ok(count)
    }
}
