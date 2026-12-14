//! One original block per forward path, with explicit edge predicates.
//! Closed token ownership supplies the final join; private effects permit
//! internal path merges without changing another lane's observations.
use super::*;
use crate::{
    blocks::QualifiedTargets,
    decode::{Operand, Val},
    instruction::Word,
};
use rspirv2::operand::IdRef;

#[derive(Clone)]
pub(in crate::emit) struct Block {
    start: usize,
    end: usize,
    branch: Option<usize>,
    targets: Vec<usize>,
}

pub(super) fn prove(
    words: &[Word],
    instructions: &[Inst],
    targets: Option<&QualifiedTargets>,
    allow_inner_breaks: bool,
    start: usize,
    end: usize,
) -> Option<Vec<Block>> {
    for at in start..end {
        let word = words[at];
        let instruction = &instructions[at];
        // The caller already owns every properly nested BSSY/BSYNC token.
        // Their intermediate rendezvous cannot be observed by private work.
        let token = matches!(instruction, Inst::Nop)
            && (matches!(word.opcode(), 0x945 | 0x941)
                || (allow_inner_breaks
                    && word.opcode() == 0x942
                    && word.word(1) == 0
                    && word.word(2) & !0x0780_0000 == 0));
        let qualified_indirect = matches!(instruction, Inst::Indirect { guard, .. } if guard.is_always())
            && targets.and_then(|t| t.at(at)).is_some();
        let exit = matches!(instruction, Inst::Exit { .. });
        if !token && !qualified_indirect && !exit && !closed::independent(instruction, word) {
            return None;
        }
    }
    blocks(instructions, targets, start, end)
}

pub(super) fn blocks(
    instructions: &[Inst],
    targets: Option<&QualifiedTargets>,
    start: usize,
    end: usize,
) -> Option<Vec<Block>> {
    let mut boundaries = BTreeSet::from([start, end]);
    for at in start..end {
        match instructions[at] {
            Inst::Branch { target, .. } => {
                if target <= at || target > end {
                    return None;
                }
                boundaries.extend([at + 1, target]);
            }
            Inst::Indirect { guard, .. } => {
                if !guard.is_always() {
                    return None;
                }
                let list = targets?.at(at)?;
                if list.is_empty() || list.iter().any(|&target| target <= at || target > end) {
                    return None;
                }
                boundaries.insert(at + 1);
                boundaries.extend(list.iter().copied());
            }
            Inst::Exit { .. } => {
                boundaries.insert(at + 1);
            }
            _ => {}
        }
    }
    let boundaries: Vec<_> = boundaries.into_iter().collect();
    Some(
        boundaries
            .windows(2)
            .map(|range| {
                let [start, next] = [range[0], range[1]];
                let last = next - 1;
                let (branch, indirect_targets) = match instructions[last] {
                    Inst::Branch { .. } | Inst::Exit { .. } => (Some(last), Vec::new()),
                    Inst::Indirect { .. } => (
                        Some(last),
                        targets
                            .and_then(|t| t.at(last))
                            .map(<[usize]>::to_vec)
                            .unwrap_or_default(),
                    ),
                    _ => (None, Vec::new()),
                };
                Block {
                    start,
                    end: branch.unwrap_or(next),
                    branch,
                    targets: indirect_targets,
                }
            })
            .collect(),
    )
}

pub(super) fn prove_router(
    words: &[Word],
    instructions: &[Inst],
    start: usize,
    router_end: usize,
    end: usize,
) -> Option<(Vec<Block>, Vec<usize>)> {
    if start >= router_end || router_end > end {
        return None;
    }
    let mut boundaries = BTreeSet::from([start, router_end]);
    let mut exits = BTreeSet::new();
    for at in start..router_end {
        let word = words[at];
        let inst = &instructions[at];
        if reconvergence::barrier(inst, word)
            || reconvergence::collective(inst)
            || reconvergence::observes_lane_order(inst, word)
            || matches!(word.opcode(), 0x941 | 0x945)
        {
            return None;
        }
        let inner_break = matches!(inst, Inst::Nop)
            && word.opcode() == 0x942
            && word.word(1) == 0
            && word.word(2) == 0x0380_0000;
        if !inner_break && !closed::independent(inst, word) {
            return None;
        }
        if let Inst::Branch { target, .. } = *inst {
            if word.opcode() != 0x947 || target <= at || target > end {
                return None;
            }
            boundaries.insert(at + 1);
            if target < router_end {
                boundaries.insert(target);
            } else {
                exits.insert(target);
            }
        }
    }
    if !matches!(
        instructions[router_end - 1],
        Inst::Branch { guard, .. } if guard.is_always()
    ) {
        exits.insert(router_end);
    }
    if exits.len() < 2 || exits.len() > 16 || *exits.first()? != router_end {
        return None;
    }
    let boundaries: Vec<_> = boundaries.into_iter().collect();
    let blocks = boundaries
        .windows(2)
        .map(|range| {
            let [bstart, next] = [range[0], range[1]];
            let last = next - 1;
            let branch = matches!(instructions[last], Inst::Branch { .. }).then_some(last);
            Block {
                start: bstart,
                end: branch.unwrap_or(next),
                branch,
                targets: Vec::new(),
            }
        })
        .collect();
    Some((blocks, exits.into_iter().collect()))
}

impl Gen {
    pub(in crate::emit) fn dispatch_break_join(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        dispatch: &crate::blocks::Plan,
        start: usize,
        end: usize,
        blocks: &[Block],
    ) -> Result<(), Error> {
        let flow = Flow {
            guest,
            instructions,
            dispatch,
            entries: BTreeSet::new(),
        };
        self.guest_span(guest, instructions, start, start + 1)?;
        self.acyclic_scope(&flow, blocks, end - 1)?;
        self.guest_span(guest, instructions, end - 1, end)
    }

    pub(super) fn acyclic_scope(
        &mut self,
        flow: &Flow<'_>,
        blocks: &[Block],
        end: usize,
    ) -> Result<(), Error> {
        let positions: BTreeMap<_, _> = blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (block.start, index))
            .collect();
        let mut incoming = vec![Vec::<u32>::new(); blocks.len()];
        if let Some(first) = incoming.first_mut() {
            first.push(self.true_id);
        }
        for (ordinal, block) in blocks.iter().enumerate() {
            let reached = incoming[ordinal]
                .iter()
                .copied()
                .reduce(|left, right| {
                    spv_binary!(self.module, OpLogicalOr, self.bool_ty, left, right)
                })
                .unwrap_or(self.false_id);
            let header = self.module.id();
            let run = self.module.id();
            let done = self.module.id();
            let merge = self.module.id();
            self.module.branch(header);
            self.module.label_id(header);
            self.module.selection_merge(merge);
            self.module.branch_cond(reached, run, merge);
            self.module.label_id(run);
            // No instruction is speculated, copied or moved across another
            // instruction on its original path, including faultable reads.
            self.guest_span(flow.guest, flow.instructions, block.start, block.end)?;
            enum BranchEval {
                Direct(usize, crate::decode::BranchGuard, u32),
                Indirect(u32),
                Exit { always: bool },
            }
            let branch = if let Some(at) = block.branch {
                match flow.instructions[at] {
                    Inst::Branch { target, guard } => {
                        Some(BranchEval::Direct(target, guard, self.branch_guard(guard)))
                    }
                    Inst::Indirect {
                        reg,
                        uniform,
                        guard,
                    } => {
                        if !guard.is_always() {
                            return Err(Error::Code);
                        }
                        let raw = if uniform {
                            self.operand(
                                Operand {
                                    val: Val::Ur(reg),
                                    abs: false,
                                    neg: false,
                                },
                                false,
                            )?
                        } else {
                            self.reg(reg)
                        };
                        let shift = self.uconst(4);
                        let pc =
                            spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, raw, shift);
                        Some(BranchEval::Indirect(pc))
                    }
                    Inst::Exit { guard, condition } => {
                        let always = guard.is_always() && condition.is_always();
                        if always {
                            self.native_return();
                        } else {
                            let outer = self.guard(guard);
                            let inner = self.guard(condition);
                            let exiting =
                                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, outer, inner);
                            let exit_bb = self.module.id();
                            let keep_bb = self.module.id();
                            self.module.selection_merge(keep_bb);
                            self.module.branch_cond(exiting, exit_bb, keep_bb);
                            self.module.label_id(exit_bb);
                            self.native_return();
                            self.module.label_id(keep_bb);
                        }
                        Some(BranchEval::Exit { always })
                    }
                    _ => return Err(Error::Code),
                }
            } else {
                None
            };
            if !matches!(branch, Some(BranchEval::Exit { always: true })) {
                self.module.branch(done);
                self.module.label_id(done);
                self.module.branch(merge);
            }
            self.module.label_id(merge);
            let mut edge = |destination: usize, value: u32| -> Result<(), Error> {
                if destination != end {
                    let next = *positions.get(&destination).ok_or(Error::Code)?;
                    if next <= ordinal {
                        return Err(Error::Code);
                    }
                    incoming[next].push(value);
                }
                Ok(())
            };
            match branch {
                Some(BranchEval::Direct(target, guard, condition)) => {
                    if guard.is_always() {
                        edge(target, reached)?;
                    } else {
                        // The false incoming value represents a block which did
                        // not execute. The predicate is read only at its real PC.
                        let taken = spv_result!(self.module, OpPhi, self.bool_ty, pair_id_ref_id_ref: [(IdRef::from(condition), IdRef::from(done)), (IdRef::from(self.false_id), IdRef::from(header))].into_iter().collect());
                        let not_taken = spv_unary!(self.module, OpLogicalNot, self.bool_ty, taken);
                        let fell = spv_binary!(
                            self.module,
                            OpLogicalAnd,
                            self.bool_ty,
                            reached,
                            not_taken
                        );
                        edge(target, taken)?;
                        edge(block.branch.unwrap() + 1, fell)?;
                    }
                }
                Some(BranchEval::Indirect(pc)) => {
                    let invalid_pc = self.uconst(u32::MAX);
                    let chosen = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(pc), IdRef::from(done)), (IdRef::from(invalid_pc), IdRef::from(header))].into_iter().collect());
                    let mut matched = self.false_id;
                    for &target in &block.targets {
                        let expected = self.uconst(target as u32);
                        let eq = spv_binary!(self.module, OpIEqual, self.bool_ty, chosen, expected);
                        let taken =
                            spv_binary!(self.module, OpLogicalAnd, self.bool_ty, reached, eq);
                        matched =
                            spv_binary!(self.module, OpLogicalOr, self.bool_ty, matched, taken);
                        edge(target, taken)?;
                    }
                    let not_matched = spv_unary!(self.module, OpLogicalNot, self.bool_ty, matched);
                    let invalid = spv_binary!(
                        self.module,
                        OpLogicalAnd,
                        self.bool_ty,
                        reached,
                        not_matched
                    );
                    let bad = self.module.id();
                    let ok = self.module.id();
                    self.module.selection_merge(ok);
                    self.module.branch_cond(invalid, bad, ok);
                    self.module.label_id(bad);
                    if self.native_fault_reporting() {
                        let shift = self.uconst(4);
                        let byte = spv_shift!(
                            self.module,
                            OpShiftLeftLogical,
                            self.uint_ty,
                            chosen,
                            shift
                        );
                        let address = self.native_widen(byte);
                        self.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
                    }
                    self.module.ret();
                    self.module.label_id(ok);
                }
                Some(BranchEval::Exit { always }) => {
                    if !always {
                        let stayed = spv_result!(self.module, OpPhi, self.bool_ty, pair_id_ref_id_ref: [(IdRef::from(self.true_id), IdRef::from(done)), (IdRef::from(self.false_id), IdRef::from(header))].into_iter().collect());
                        edge(block.branch.unwrap() + 1, stayed)?;
                    }
                }
                None => {
                    edge(block.end, reached)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn acyclic_router(
        &mut self,
        flow: &Flow<'_>,
        blocks: &[Block],
        router_end: usize,
        targets: &[usize],
    ) -> Result<u32, Error> {
        let positions: BTreeMap<_, _> = blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (block.start, index))
            .collect();
        let target_pos: BTreeMap<_, _> = targets
            .iter()
            .enumerate()
            .map(|(index, &pc)| (pc, index))
            .collect();
        let mut incoming = vec![Vec::<u32>::new(); blocks.len()];
        let mut exit_hits = vec![Vec::<u32>::new(); targets.len()];
        if let Some(first) = incoming.first_mut() {
            first.push(self.true_id);
        }
        for (ordinal, block) in blocks.iter().enumerate() {
            let reached = incoming[ordinal]
                .iter()
                .copied()
                .reduce(|left, right| {
                    spv_binary!(self.module, OpLogicalOr, self.bool_ty, left, right)
                })
                .unwrap_or(self.false_id);
            let header = self.module.id();
            let run = self.module.id();
            let done = self.module.id();
            let merge = self.module.id();
            self.module.branch(header);
            self.module.label_id(header);
            self.module.selection_merge(merge);
            self.module.branch_cond(reached, run, merge);
            self.module.label_id(run);
            self.guest_span(flow.guest, flow.instructions, block.start, block.end)?;
            let branch = if let Some(at) = block.branch {
                let Inst::Branch { target, guard } = flow.instructions[at] else {
                    return Err(Error::Code);
                };
                Some((target, guard, self.branch_guard(guard)))
            } else {
                None
            };
            self.module.branch(done);
            self.module.label_id(done);
            self.module.branch(merge);
            self.module.label_id(merge);
            let mut edge = |destination: usize, value: u32| -> Result<(), Error> {
                if destination < router_end {
                    let next = *positions.get(&destination).ok_or(Error::Code)?;
                    if next <= ordinal {
                        return Err(Error::Code);
                    }
                    incoming[next].push(value);
                } else {
                    let slot = *target_pos.get(&destination).ok_or(Error::Code)?;
                    exit_hits[slot].push(value);
                }
                Ok(())
            };
            if let Some((target, guard, condition)) = branch {
                if guard.is_always() {
                    edge(target, reached)?;
                } else {
                    let taken = spv_result!(self.module, OpPhi, self.bool_ty, pair_id_ref_id_ref: [(IdRef::from(condition), IdRef::from(done)), (IdRef::from(self.false_id), IdRef::from(header))].into_iter().collect());
                    let not_taken = spv_unary!(self.module, OpLogicalNot, self.bool_ty, taken);
                    let fell =
                        spv_binary!(self.module, OpLogicalAnd, self.bool_ty, reached, not_taken);
                    edge(target, taken)?;
                    edge(block.branch.unwrap() + 1, fell)?;
                }
            } else {
                edge(block.end, reached)?;
            }
        }
        let mut chosen = self.uconst(*targets.last().ok_or(Error::Code)? as u32);
        for (&pc, hits) in targets[..targets.len() - 1]
            .iter()
            .zip(&exit_hits[..targets.len() - 1])
            .rev()
        {
            let hit = hits
                .iter()
                .copied()
                .reduce(|left, right| {
                    spv_binary!(self.module, OpLogicalOr, self.bool_ty, left, right)
                })
                .unwrap_or(self.false_id);
            let val = self.uconst(pc as u32);
            chosen = self.module.select(self.uint_ty, hit, val, chosen);
        }
        Ok(chosen)
    }
}
