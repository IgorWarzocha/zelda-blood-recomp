//! One original block per forward path, with explicit edge predicates.
//! Closed token ownership supplies the final join; private effects permit
//! internal path merges without changing another lane's observations.
use super::*;
use crate::instruction::Word;
use rspirv2::operand::IdRef;

#[derive(Clone)]
pub(in crate::emit) struct Block {
    start: usize,
    end: usize,
    branch: Option<usize>,
}

pub(super) fn prove(
    words: &[Word],
    instructions: &[Inst],
    start: usize,
    end: usize,
) -> Option<Vec<Block>> {
    for at in start..end {
        let word = words[at];
        let instruction = &instructions[at];
        // The caller already owns every properly nested BSSY/BSYNC token.
        // Their intermediate rendezvous cannot be observed by private work.
        let token = matches!(instruction, Inst::Nop) && matches!(word.opcode(), 0x945 | 0x941);
        if !token && !closed::independent(instruction, word) {
            return None;
        }
    }
    blocks(instructions, start, end)
}

pub(super) fn blocks(instructions: &[Inst], start: usize, end: usize) -> Option<Vec<Block>> {
    let mut boundaries = BTreeSet::from([start, end]);
    for at in start..end {
        if let Inst::Branch { target, .. } = instructions[at] {
            if target <= at || target > end {
                return None;
            }
            boundaries.extend([at + 1, target]);
        }
    }
    let boundaries: Vec<_> = boundaries.into_iter().collect();
    Some(
        boundaries
            .windows(2)
            .map(|range| {
                let [start, next] = [range[0], range[1]];
                let branch =
                    matches!(instructions[next - 1], Inst::Branch { .. }).then_some(next - 1);
                Block {
                    start,
                    end: branch.unwrap_or(next),
                    branch,
                }
            })
            .collect(),
    )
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
                if destination != end {
                    let next = *positions.get(&destination).ok_or(Error::Code)?;
                    if next <= ordinal {
                        return Err(Error::Code);
                    }
                    incoming[next].push(value);
                }
                Ok(())
            };
            if let Some((target, guard, condition)) = branch {
                if guard.is_always() {
                    edge(target, reached)?;
                } else {
                    // The false incoming value represents a block which did
                    // not execute. The predicate is read only at its real PC.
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
        Ok(())
    }
}
