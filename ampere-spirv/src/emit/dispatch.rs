//! Unknown PCs retain every legal entry without merging every register at each one.
use super::*;
use rspirv2::{
    core::operands::{GroupOperation, Scope},
    operand::{IdRef, IdScope, LiteralConst},
};
use std::collections::BTreeMap;

struct Region<'a> {
    index: usize,
    entry_end: usize,
    body_end: usize,
    term: Term,
    straight: bool,
    island: Option<&'a flow::Island>,
}

const MAX_DISPATCH_SUFFIX: usize = 12;

fn straight(instruction: &Inst) -> bool {
    // Keep heavy memory/constant/local/attribute loads out of `dispatch_suffix`
    // so `full` + `partial` never duplicates page-table walks or bounds checks.
    predication::straight(instruction)
        && !matches!(
            instruction,
            Inst::Mem { .. }
                | Inst::Atom { .. }
                | Inst::AttrLoad { .. }
                | Inst::AttrStore { .. }
                | Inst::Ldc { .. }
                | Inst::CBufLoad { .. }
                | Inst::Local { .. }
        )
        && !matches!(
            instruction,
            Inst::Native { word, .. }
                if matches!(
                    word.opcode(),
                    0x381 | 0x981 | 0x386 | 0x986 | 0x98e | 0x9a8 | 0x3a8 | 0x3a9
                        | 0xf8c | 0x38c | 0x38d | 0x387 | 0x983 | 0x987 | 0x388 | 0x984 | 0x988
                        | 0xb82 | 0xab9 | 0xabb
                )
        )
}

impl Gen {
    pub(super) fn dispatch_flow(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        plan: &crate::blocks::Plan,
        islands: &BTreeMap<usize, flow::Island>,
    ) -> Result<(), Error> {
        let regions = self.dispatch_regions(instructions, plan, islands);
        self.pc_dispatch(guest, instructions, plan, &regions, None)
    }

    fn pc_dispatch(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        plan: &crate::blocks::Plan,
        regions: &[Region<'_>],
        finish: Option<usize>,
    ) -> Result<(), Error> {
        let labels: Vec<_> = regions.iter().map(|_| self.module.id()).collect();
        let direct = Cases::new(regions, instructions);
        let head = self.module.id();
        let dispatch = self.module.id();
        let run = self.module.id();
        let switch_merge = self.module.id();
        let after = self.module.id();
        let missing = self.module.id();
        let cont = self.module.id();
        let exit = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let checked_pc = finish.map(|finish| {
            let pc = self.load(self.fn_uint, self.pc);
            let finish = self.uconst(finish as u32);
            let done = spv_binary!(self.module, OpIEqual, self.bool_ty, pc, finish);
            (pc, done)
        });
        self.module.loop_merge(exit, cont);
        if let Some((_, done)) = checked_pc {
            self.module.branch_cond(done, exit, dispatch);
        } else {
            self.module.branch(dispatch);
        }
        self.module.label_id(dispatch);
        self.loop_depth += 1;
        let pc = checked_pc.map_or_else(|| self.load(self.fn_uint, self.pc), |(pc, _)| pc);
        // Step only active lanes at the lowest scheduling key so divergent
        // paths reconverge at join points before subgroup collectives,
        // workgroup barriers, or quad derivatives. High-PC CALL.REL callees
        // sort ahead of main code so a lane finishes its call before peers
        // advance past the call site.
        let key = if let Some(floor) = callee_floor(guest, instructions, regions) {
            let floor = self.uconst(floor as u32);
            let in_callee = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, pc, floor);
            let main_bit = self.uconst(0x8000_0000);
            let main_key = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, pc, main_bit);
            self.module.select(self.uint_ty, in_callee, pc, main_key)
        } else {
            pc
        };
        let scope = self.uconst(Scope::Subgroup as u32);
        let min_key = spv_result!(
            self.module,
            OpGroupNonUniformUMin,
            self.uint_ty,
            execution: IdScope::from(scope),
            operation: GroupOperation::Reduce,
            value: IdRef::from(key),
            cluster_size: None
        );
        let ready = spv_binary!(self.module, OpIEqual, self.bool_ty, key, min_key);
        self.module.selection_merge(after);
        self.module.branch_cond(ready, run, after);
        self.module.label_id(run);
        // A case-to-case destination must immediately follow its predecessor
        // in OpSwitch's operand order. Preserve every original selectable PC.
        let cases: Vec<_> = direct
            .order
            .iter()
            .flat_map(|&ordinal| {
                let region = &regions[ordinal];
                let label = labels[ordinal];
                (region.index..region.entry_end)
                    .map(move |index| (LiteralConst::from(index as u32), IdRef::from(label)))
            })
            .collect();
        self.module.selection_merge(switch_merge);
        self.module.switch_u32(pc, missing, cases)?;
        self.module.label_id(missing);
        if self.native_fault_reporting() {
            let shift = self.uconst(4);
            let byte = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, pc, shift);
            let address = self.native_widen(byte);
            self.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
        }
        self.module.ret();
        for &ordinal in &direct.order {
            let region = &regions[ordinal];
            self.module.label_id(labels[ordinal]);
            if let Some(island) = region.island {
                self.dispatch_island(guest, instructions, plan, region.index, island)?;
            } else if region.entry_end > region.index + 1 {
                self.dispatch_suffix(guest, instructions, region.index, region.body_end, pc)?;
            } else {
                self.guest_span(guest, instructions, region.index, region.body_end)?;
            }
            if region.island.is_none() && self.shared_branch_barrier.contains(&region.body_end) {
                self.subgroup_shared_barrier();
            }
            if let Some(next) = direct.successor[ordinal] {
                self.module.branch(labels[next]);
            } else {
                self.term(&region.term, exit, switch_merge)?;
            }
        }
        self.module.label_id(switch_merge);
        self.module.branch(after);
        self.module.label_id(after);
        self.module.branch(cont);
        self.module.label_id(cont);
        self.module.branch(head);
        self.module.label_id(exit);
        self.loop_depth -= 1;
        if finish.is_none() {
            self.native_return();
        }
        Ok(())
    }

    pub(super) fn dispatch_island(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        plan: &crate::blocks::Plan,
        start: usize,
        island: &flow::Island,
    ) -> Result<(), Error> {
        let (split, straight) = match &island.body {
            flow::IslandBody::Guarded { split, straight } => (*split, *straight),
            flow::IslandBody::Closed => {
                return self.dispatch_interval(guest, instructions, plan, start, island.end);
            }
            flow::IslandBody::Forward => return Err(Error::Code),
            flow::IslandBody::BreakJoin(blocks) => {
                return self.dispatch_break_join(
                    guest,
                    instructions,
                    plan,
                    start,
                    island.end,
                    blocks,
                );
            }
        };
        let sync = island.end - 1;
        let Inst::Branch { guard, .. } = instructions[split] else {
            return Err(Error::Code);
        };
        self.guest_span(guest, instructions, start, split)?;
        if self.shared_branch_barrier.contains(&split) {
            self.subgroup_shared_barrier();
        }
        let condition = self.branch_guard(guard);
        let run = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(condition, merge, run);
        self.module.label_id(run);
        let first = split + 1;
        if straight {
            self.guest_span(guest, instructions, first, sync)?;
        } else {
            self.dispatch_interval(guest, instructions, plan, first, sync)?;
        }
        self.module.branch(merge);
        self.module.label_id(merge);
        self.guest_span(guest, instructions, sync, island.end)
    }

    fn dispatch_interval(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        plan: &crate::blocks::Plan,
        start: usize,
        end: usize,
    ) -> Result<(), Error> {
        let pc = self.uconst(start as u32);
        self.store(self.pc, pc);
        // Keep every original block entry and the original case bodies. The
        // sole change is that this PC loop rejoins at its proved successor.
        let body: Vec<_> = plan
            .steps
            .iter()
            .filter(|step| (start..end).contains(&step.index))
            .map(Region::step)
            .collect();
        self.pc_dispatch(guest, instructions, plan, &body, Some(end))
    }

    fn dispatch_regions<'a>(
        &self,
        instructions: &[Inst],
        plan: &crate::blocks::Plan,
        islands: &'a BTreeMap<usize, flow::Island>,
    ) -> Vec<Region<'a>> {
        let targets: BTreeSet<_> = instructions
            .iter()
            .filter_map(|inst| match inst {
                Inst::Branch { target, .. } => Some(*target),
                _ => None,
            })
            .collect();
        let mut regions = Vec::<Region<'_>>::new();
        let mut island_end = 0;
        for step in &plan.steps {
            if step.index < island_end {
                continue;
            }
            if let Some(island) = islands.get(&step.index)
                && !matches!(island.body, flow::IslandBody::Forward)
            {
                island_end = island.end;
                regions.push(Region {
                    index: step.index,
                    entry_end: step.index + 1,
                    body_end: island.end,
                    term: Term::Fall(island.end),
                    straight: false,
                    island: Some(island),
                });
                continue;
            }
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
                && previous.body_end - previous.index < MAX_DISPATCH_SUFFIX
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
                    island: None,
                });
            }
        }
        regions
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
        let complete = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, pc, first);
        let full = self.module.id();
        let partial = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(complete, full, partial);
        self.module.label_id(full);
        self.guest_span(guest, instructions, start, end - 1)?;
        self.module.branch(done);
        self.module.label_id(partial);
        // Keep all interior targets. Skip each prefix instruction completely,
        // without merging the whole register file at every original case.
        for index in start + 1..end - 1 {
            let site = self.uconst(index as u32);
            let entered = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, pc, site);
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

impl Region<'_> {
    fn step(step: &crate::blocks::Step) -> Self {
        Self {
            index: step.index,
            entry_end: step.index + 1,
            body_end: step.body_end,
            term: step.term,
            straight: false,
            island: None,
        }
    }
}

fn callee_floor(guest: &Guest, instructions: &[Inst], regions: &[Region<'_>]) -> Option<usize> {
    let mut min_target = usize::MAX;
    let mut max_caller = 0;
    let mut found = false;
    for region in regions {
        for at in region.index..region.body_end {
            if guest.words[at].opcode() == 0x944
                && let Inst::Branch { target, .. } = instructions[at]
                && regions.iter().any(|r| r.index == target)
            {
                min_target = min_target.min(target);
                max_caller = max_caller.max(at);
                found = true;
            }
        }
    }
    (found && min_target > max_caller).then_some(min_target)
}

// Adjacent case chains keep SPIR-V's switch fallthrough rules explicit.
struct Cases {
    pub order: Vec<usize>,
    pub successor: Vec<Option<usize>>,
}

impl Cases {
    pub fn new(regions: &[Region<'_>], instructions: &[Inst]) -> Self {
        let entries: BTreeMap<_, _> = regions
            .iter()
            .enumerate()
            .map(|(ordinal, region)| (region.index, ordinal))
            .collect();
        // Any block that is also a branch/jump/indirect destination is a join
        // point and must return to the min-PC loop header so divergent lanes
        // reconverge before entering it.
        let mut jump_targets = BTreeSet::new();
        let mut has_indirect = false;
        for region in regions {
            match region.term {
                Term::Jump { target, .. } => {
                    jump_targets.insert(target);
                }
                Term::Indirect { .. } => {
                    has_indirect = true;
                }
                _ => {}
            }
            for inst in &instructions[region.index..region.body_end] {
                match *inst {
                    Inst::Branch { target, .. } => {
                        jump_targets.insert(target);
                    }
                    Inst::Indirect { .. } => {
                        has_indirect = true;
                    }
                    _ => {}
                }
            }
        }
        let mut successor = vec![None; regions.len()];
        let mut predecessor = vec![None; regions.len()];
        // Only allow direct fallthrough into an immediately adjacent region
        // with no other incoming edges (and when no indirect RET could land on
        // it), so min-PC reconvergence can never be bypassed at a join point.
        if !has_indirect {
            for (ordinal, region) in regions.iter().enumerate() {
                if let Term::Fall(next) = region.term
                    && next == region.body_end
                    && !jump_targets.contains(&next)
                    && let Some(&target) = entries.get(&next)
                    && target > ordinal
                    && predecessor[target].is_none()
                {
                    successor[ordinal] = Some(target);
                    predecessor[target] = Some(ordinal);
                }
            }
        }
        let mut order = Vec::with_capacity(regions.len());
        for root in 0..regions.len() {
            if predecessor[root].is_some() {
                continue;
            }
            let mut next = Some(root);
            while let Some(ordinal) = next {
                order.push(ordinal);
                next = successor[ordinal];
            }
        }
        Self { order, successor }
    }
}
