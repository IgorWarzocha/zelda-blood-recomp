//! Loop labels own real backedges, while guarded exits remain normal guest returns.
use super::*;
use rspirv2::operand::{IdRef, ZeroOrMore};

pub(super) struct LoopExits {
    merge: u32,
    continued: Option<u32>,
    // OpPhi pairs: which tail to run, and the actual predecessor label.
    selection: Option<ZeroOrMore<(IdRef, IdRef)>>,
    epilogue: Option<Epilogue>,
}

impl LoopExits {
    pub(super) fn scope(merge: u32) -> Self {
        Self {
            merge,
            continued: None,
            selection: None,
            epilogue: None,
        }
    }

    pub(super) fn merge(&self) -> u32 {
        self.merge
    }

    fn record(&mut self, value: u32, predecessor: u32) {
        if let Some(selection) = &mut self.selection {
            selection.push((IdRef::from(value), IdRef::from(predecessor)));
        }
    }
}

impl Gen {
    pub(super) fn single_pass_scope(
        &mut self,
        flow: &Flow<'_>,
        body: &[Node],
        falls: bool,
    ) -> Result<(), Error> {
        let header = self.module.id();
        let run = self.module.id();
        let continued = self.module.id();
        let merge = self.module.id();
        self.module.branch(header);
        self.module.label_id(header);
        self.module.loop_merge(merge, continued);
        self.module.branch(run);
        self.module.label_id(run);
        let mut exits = LoopExits::scope(merge);
        self.loop_depth += 1;
        let res = self.forward_nodes(flow, body, Some(&mut exits));
        self.loop_depth -= 1;
        res?;
        if falls {
            self.module.branch(merge);
        }
        // This backedge is structurally required and dynamically unreachable.
        // The matching guest token owns one pass and its real early exits.
        self.module.label_id(continued);
        self.module.branch(header);
        self.module.label_id(merge);
        Ok(())
    }

    pub(super) fn natural_loop(
        &mut self,
        flow: &Flow<'_>,
        latch: usize,
        body: &[Node],
        falls: bool,
        select_tail: bool,
        epilogue: Option<Epilogue>,
    ) -> Result<Option<u32>, Error> {
        let header = self.module.id();
        let run = self.module.id();
        let continue_target = self.module.id();
        let merge = self.module.id();
        self.module.branch(header);
        self.module.label_id(header);
        self.module.loop_merge(merge, continue_target);
        self.module.branch(run);
        self.module.label_id(run);
        let mut exits = LoopExits {
            merge,
            continued: None,
            selection: select_tail.then(ZeroOrMore::new),
            epilogue,
        };
        self.loop_depth += 1;
        let res = self.forward_nodes(flow, body, Some(&mut exits));
        self.loop_depth -= 1;
        res?;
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
        match flow.instructions[latch] {
            Inst::Branch { guard, .. } if !guard.is_always() => {
                let condition = self.branch_guard(guard);
                exits.record(self.false_id, continue_target);
                self.module.branch_cond(condition, header, merge);
            }
            Inst::Branch { .. } => self.module.branch(header),
            _ => return Err(Error::Code),
        }
        self.module.label_id(merge);
        Ok(exits
            .selection
            .map(|pairs| spv_result!(self.module, OpPhi, self.bool_ty, pair_id_ref_id_ref: pairs)))
    }

    pub(super) fn continue_loop(
        &mut self,
        flow: &Flow<'_>,
        body: &[Node],
        falls: bool,
        select_tail: bool,
    ) -> Result<Option<u32>, Error> {
        let header = self.module.id();
        let run = self.module.id();
        let continued = self.module.id();
        let merge = self.module.id();
        self.module.branch(header);
        self.module.label_id(header);
        self.module.loop_merge(merge, continued);
        self.module.branch(run);
        self.module.label_id(run);
        let mut exits = LoopExits {
            merge,
            continued: Some(continued),
            selection: select_tail.then(ZeroOrMore::new),
            epilogue: None,
        };
        // Each original backedge evaluates its own predicate and barrier in
        // the body. An early continue must not execute the final guest latch.
        self.loop_depth += 1;
        let res = self.forward_nodes(flow, body, Some(&mut exits));
        self.loop_depth -= 1;
        res?;
        if falls {
            let fall = self.module.id();
            self.module.branch(fall);
            self.module.label_id(fall);
            exits.record(self.false_id, fall);
            self.module.branch(merge);
        }
        self.module.label_id(continued);
        // One synthetic continuation owns the only SPIR-V backedge. No guest
        // operation is hoisted here or duplicated across predecessor paths.
        self.module.branch(header);
        self.module.label_id(merge);
        Ok(exits
            .selection
            .map(|pairs| spv_result!(self.module, OpPhi, self.bool_ty, pair_id_ref_id_ref: pairs)))
    }

    pub(super) fn natural_loop_continue(
        &mut self,
        index: usize,
        guard: BranchGuard,
        exits: &LoopExits,
    ) -> Result<(), Error> {
        let continued = exits.continued.ok_or(Error::Code)?;
        if self.shared_branch_barrier.contains(&index) {
            self.subgroup_shared_barrier();
        }
        if guard.is_always() {
            self.module.branch(continued);
        } else {
            let condition = self.branch_guard(guard);
            let run = self.module.id();
            let keep = self.module.id();
            self.module.selection_merge(keep);
            self.module.branch_cond(condition, run, keep);
            self.module.label_id(run);
            self.module.branch(continued);
            self.module.label_id(keep);
        }
        Ok(())
    }

    pub(super) fn loop_exit_tails(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        primary_start: usize,
        selection: Option<u32>,
        tails: ExitTails,
    ) -> Result<(), Error> {
        let selection = selection.ok_or(Error::Code)?;
        let primary = self.module.id();
        let alternate = self.module.id();
        let join = self.module.id();
        self.module.selection_merge(join);
        self.module.branch_cond(selection, alternate, primary);
        self.module.label_id(primary);
        self.guest_span(guest, instructions, primary_start, tails.alternate - 1)?;
        self.module.branch(join);
        self.module.label_id(alternate);
        self.guest_span(guest, instructions, tails.alternate, tails.alt_end)?;
        self.module.branch(join);
        self.module.label_id(join);
        Ok(())
    }

    pub(super) fn loop_outer_break(
        &mut self,
        flow: &Flow<'_>,
        primary_start: usize,
        selection: Option<u32>,
        outer: OuterBreak,
        enclosing: &mut LoopExits,
    ) -> Result<(), Error> {
        let selection = selection.ok_or(Error::Code)?;
        let take_outer = self.module.id();
        let keep = self.module.id();
        self.module.selection_merge(keep);
        self.module.branch_cond(selection, take_outer, keep);
        self.module.label_id(take_outer);
        if outer.tail_start < outer.tail_end {
            self.guest_span(
                flow.guest,
                flow.instructions,
                outer.tail_start,
                outer.tail_end,
            )?;
        }
        if !outer.enclosing_alternate
            && let Some(tail) = enclosing.epilogue
        {
            self.guest_span(flow.guest, flow.instructions, tail.start, tail.end)?;
        }
        enclosing.record(
            if outer.enclosing_alternate {
                self.true_id
            } else {
                self.false_id
            },
            take_outer,
        );
        self.module.branch(enclosing.merge);
        self.module.label_id(keep);
        if primary_start < outer.primary_end {
            self.guest_span(
                flow.guest,
                flow.instructions,
                primary_start,
                outer.primary_end,
            )?;
        }
        Ok(())
    }

    pub(super) fn natural_loop_break(
        &mut self,
        flow: &Flow<'_>,
        index: usize,
        guard: BranchGuard,
        alternate: bool,
        tail: Option<(usize, usize)>,
        exits: &mut LoopExits,
    ) -> Result<(), Error> {
        if self.shared_branch_barrier.contains(&index) {
            self.subgroup_shared_barrier();
        }
        if guard.is_always()
            && exits.selection.is_none()
            && tail.is_none()
            && (alternate || exits.epilogue.is_none())
        {
            self.module.branch(exits.merge);
            return Ok(());
        }
        let run = self.module.id();
        let keep = if guard.is_always() {
            self.module.branch(run);
            None
        } else {
            let condition = self.branch_guard(guard);
            let keep = self.module.id();
            self.module.selection_merge(keep);
            self.module.branch_cond(condition, run, keep);
            Some(keep)
        };
        self.module.label_id(run);
        if let Some((start, end)) = tail
            && start < end
        {
            self.guest_span(flow.guest, flow.instructions, start, end)?;
        }
        if !alternate && let Some(tail) = exits.epilogue {
            self.guest_span(flow.guest, flow.instructions, tail.start, tail.end)?;
        }
        exits.record(
            if alternate {
                self.true_id
            } else {
                self.false_id
            },
            run,
        );
        self.module.branch(exits.merge);
        if let Some(keep) = keep {
            self.module.label_id(keep);
        }
        Ok(())
    }

    pub(super) fn terminal_tail(
        &mut self,
        flow: &Flow<'_>,
        index: usize,
        guard: BranchGuard,
        start: usize,
        exit: usize,
    ) -> Result<(), Error> {
        if self.shared_branch_barrier.contains(&index) {
            self.subgroup_shared_barrier();
        }
        let merge = if guard.is_always() {
            None
        } else {
            let condition = self.branch_guard(guard);
            let run = self.module.id();
            let merge = self.module.id();
            self.module.selection_merge(merge);
            self.module.branch_cond(condition, run, merge);
            self.module.label_id(run);
            Some(merge)
        };
        self.guest_span(flow.guest, flow.instructions, start, exit)?;
        self.native_return();
        if let Some(merge) = merge {
            self.module.label_id(merge);
        }
        Ok(())
    }
}
