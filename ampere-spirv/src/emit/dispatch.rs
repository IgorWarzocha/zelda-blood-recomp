//! Unknown PCs retain every legal entry without merging every register at each one.
use super::*;

struct Region {
    index: usize,
    entry_end: usize,
    body_end: usize,
    term: Term,
    straight: bool,
}

fn straight(instruction: &Inst) -> bool {
    predication::straight(instruction)
        && !matches!(
            instruction,
            Inst::Mem { store: true, .. } | Inst::Atom { .. } | Inst::AttrStore { .. }
        )
        && !matches!(
            instruction,
            Inst::Native { word, .. }
                if matches!(
                    word.opcode(),
                    0x386 | 0x986 | 0x98e | 0x9a8 | 0x3a8 | 0x3a9
                        | 0xf8c | 0x38c | 0x38d | 0x388 | 0x984 | 0x988
                )
        )
}

impl Gen {
    pub(super) fn dispatch_flow(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        plan: &crate::blocks::Plan,
    ) -> Result<(), Error> {
        let regions = self.dispatch_regions(instructions, plan);
        let labels: Vec<_> = regions.iter().map(|_| self.module.id()).collect();
        let case_labels: BTreeMap<_, _> = regions
            .iter()
            .zip(&labels)
            .flat_map(|(region, &label)| {
                (region.index..region.entry_end).map(move |index| (index, label))
            })
            .collect();
        let head = self.module.id();
        let dispatch = self.module.id();
        let after = self.module.id();
        let missing = self.module.id();
        let cont = self.module.id();
        let exit = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        self.module.loop_merge(exit, cont);
        self.module.branch(dispatch);
        self.module.label_id(dispatch);
        let pc = self.load(self.fn_uint, self.pc);
        let cases: Vec<_> = case_labels
            .iter()
            .map(|(&index, &label)| (index as u32, label))
            .collect();
        self.module.selection_merge(after);
        self.module.switch(pc, missing, &cases);
        self.module.label_id(missing);
        if self.native.is_some() {
            let shift = self.uconst(4);
            let byte = self.module.with_id(196, self.uint_ty, &[pc, shift]);
            let address = self.native_widen(byte);
            self.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
        }
        self.module.ret();
        for (region, &label) in regions.iter().zip(&labels) {
            self.module.label_id(label);
            if region.entry_end > region.index + 1 {
                self.dispatch_suffix(guest, instructions, region.index, region.body_end, pc)?;
            } else {
                self.dispatch_body(guest, instructions, region.index, region.body_end)?;
            }
            if self.shared_branch_barrier.contains(&region.body_end) {
                self.subgroup_shared_barrier();
            }
            if let Term::Fall(next) = region.term
                && let Some(&label) = case_labels.get(&next)
            {
                self.module.branch(label);
            } else {
                self.term(&region.term, exit, after)?;
            }
        }
        self.module.label_id(after);
        self.module.branch(cont);
        self.module.label_id(cont);
        self.module.branch(head);
        self.module.label_id(exit);
        self.native_return();
        Ok(())
    }

    fn dispatch_regions(&self, instructions: &[Inst], plan: &crate::blocks::Plan) -> Vec<Region> {
        let targets: BTreeSet<_> = instructions
            .iter()
            .filter_map(|inst| match inst {
                Inst::Branch { target, .. } => Some(*target),
                _ => None,
            })
            .collect();
        let mut regions = Vec::<Region>::new();
        for step in &plan.steps {
            // No collective, derivative, fence, predicate writer or unknown
            // operation may move into separate full-entry/interior-entry arms.
            // Barriers keep their original convergence boundary on both sides.
            let straight = plan.instruction_dispatch
                && step.body_end == step.index + 1
                && matches!(step.term, Term::Fall(next) if next == step.body_end)
                && straight(&instructions[step.index])
                && !self.shared_load_barrier.contains(&step.index)
                && !self.shared_branch_barrier.contains(&step.index)
                && !self.shared_branch_barrier.contains(&step.body_end);
            if straight
                && !targets.contains(&step.index)
                && let Some(previous) = regions.last_mut()
                && previous.straight
                && previous.body_end == step.index
            {
                previous.entry_end = step.index + 1;
                previous.body_end = step.body_end;
                previous.term = step.term;
            } else {
                regions.push(Region {
                    index: step.index,
                    entry_end: step.index + 1,
                    body_end: step.body_end,
                    term: step.term,
                    straight,
                });
            }
        }
        regions
    }

    fn dispatch_body(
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

    fn dispatch_suffix(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        start: usize,
        end: usize,
        pc: u32,
    ) -> Result<(), Error> {
        let first = self.uconst(start as u32);
        // A direct fallthrough still carries its earlier dispatch PC. It also
        // enters the complete region, without any per-instruction entry checks.
        let complete = self.module.with_id(178, self.bool_ty, &[pc, first]);
        let full = self.module.id();
        let partial = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(complete, full, partial);
        self.module.label_id(full);
        self.dispatch_body(guest, instructions, start, end - 1)?;
        self.module.branch(done);
        self.module.label_id(partial);
        // Keep all interior targets. Skip each prefix instruction completely,
        // without merging the whole register file at every original case.
        for index in start + 1..end - 1 {
            let site = self.uconst(index as u32);
            let entered = self.module.with_id(178, self.bool_ty, &[pc, site]);
            let run = self.module.id();
            let next = self.module.id();
            self.module.selection_merge(next);
            self.module.branch_cond(entered, run, next);
            self.module.label_id(run);
            self.guest_sequence(guest, instructions, index, 1)?;
            self.module.branch(next);
            self.module.label_id(next);
        }
        self.module.branch(done);
        self.module.label_id(done);
        // Every possible entry reaches this instruction. Emitting it once
        // also reunites the full and partial paths before the next region.
        self.guest_sequence(guest, instructions, end - 1, 1)?;
        Ok(())
    }
}
