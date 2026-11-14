//! Loop labels own real backedges, while guarded exits remain normal guest returns.
use super::*;

impl Gen {
    pub(super) fn natural_loop(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        entries: &BTreeSet<usize>,
        latch: usize,
        body: &[Node],
        falls: bool,
    ) -> Result<(), Error> {
        let header = self.module.id();
        let run = self.module.id();
        let continue_target = self.module.id();
        let merge = self.module.id();
        self.module.branch(header);
        self.module.label_id(header);
        self.module.loop_merge(merge, continue_target);
        self.module.branch(run);
        self.module.label_id(run);
        self.forward_nodes(guest, instructions, body, entries, Some(merge))?;
        if falls {
            self.module.branch(continue_target);
        }
        self.module.label_id(continue_target);
        if self.shared_branch_barrier.contains(&latch) {
            self.subgroup_shared_barrier();
        }
        // A predicated backedge is a do/while latch. Read its predicate after
        // the body and the original shared-memory barrier, just as the guest
        // does. Its untaken edge is the validated interval end.
        match instructions[latch] {
            Inst::Branch { guard, .. } if !guard.is_always() => {
                let condition = self.guard(guard);
                self.module.branch_cond(condition, header, merge);
            }
            Inst::Branch { .. } => self.module.branch(header),
            _ => return Err(Error::Code),
        }
        self.module.label_id(merge);
        Ok(())
    }

    pub(super) fn natural_loop_break(&mut self, index: usize, guard: Guard, target: u32) {
        if self.shared_branch_barrier.contains(&index) {
            self.subgroup_shared_barrier();
        }
        if guard.is_always() {
            self.module.branch(target);
        } else {
            let condition = self.guard(guard);
            let run = self.module.id();
            let keep = self.module.id();
            self.module.selection_merge(keep);
            self.module.branch_cond(condition, run, keep);
            self.module.label_id(run);
            self.module.branch(target);
            self.module.label_id(keep);
        }
    }
}
