//! Caller-independent entry and epilogue facts, memoized by target and link.
use super::{Call, relative, writes};
use crate::{
    blocks::edges::{Edges, Ranges},
    decode::Inst,
    instruction::Word,
};

pub(super) struct Index {
    pub branches: Edges,
    noncall_entries: Ranges,
    indirects: Vec<usize>,
}

impl Index {
    pub(super) fn new(words: &[Word], insts: &[Inst]) -> Self {
        let edges: Vec<_> = insts
            .iter()
            .enumerate()
            .filter_map(|(at, inst)| {
                if let Inst::Branch { target, .. } = inst {
                    Some((at, *target))
                } else {
                    None
                }
            })
            .collect();
        Self {
            noncall_entries: Ranges::new(
                edges
                    .iter()
                    .filter(|&&(at, _)| words[at].opcode() != 0x944)
                    .map(|&(at, target)| (target, at)),
            ),
            branches: Edges::new(edges),
            indirects: insts
                .iter()
                .enumerate()
                .filter_map(|(at, inst)| matches!(inst, Inst::Indirect { .. }).then_some(at))
                .collect(),
        }
    }

    pub(super) fn prove(
        &self,
        words: &[Word],
        insts: &[Inst],
        target: usize,
        link: u8,
    ) -> Option<Call> {
        if target == 0 || target >= insts.len() {
            return None;
        }
        let closed_entry = match insts[target - 1] {
            Inst::Exit { guard, condition } => guard.is_always() && condition.is_always(),
            Inst::Kill { guard } | Inst::Indirect { guard, .. } => guard.is_always(),
            Inst::Branch { guard, .. } => guard.is_always() && words[target - 1].opcode() != 0x944,
            _ => false,
        };
        if !closed_entry {
            return None;
        }
        let ret = *self
            .indirects
            .get(self.indirects.partition_point(|&at| at < target))?;
        let Inst::Indirect {
            reg,
            guard,
            uniform: false,
        } = insts[ret]
        else {
            return None;
        };
        if words[ret].opcode() != 0x950
            || !guard.is_always()
            || relative(words[ret]) + (ret as i64 + 1) * 16 != 0
        {
            return None;
        }
        let mut alias = (reg == link).then_some(target);
        for at in target..ret {
            if let Inst::Branch { target: next, .. } = insts[at] {
                if words[at].opcode() == 0x944 || next < target || next > ret {
                    return None;
                }
                continue;
            }
            if !writes::preserves(&insts[at], link) {
                return None;
            }
            if !writes::preserves(&insts[at], reg) {
                alias = (words[at].opcode() == 0x202
                    && words[at].predicate() == 7
                    && words[at].bits(32, 8) == u32::from(link))
                .then_some(at);
            }
        }
        let alias = alias?;
        // Only CALL may enter the header; every interior entry is forbidden.
        if self.noncall_entries.query(target..ret + 1).outside(target..ret + 1)
            || self.branches.incoming.query(target + 1..ret + 1).outside(target..ret + 1)
            // Internal branches already proved bounded by the epilogue above.
            || self.branches.outgoing.query(target..alias).maximum().is_some_and(|next| next > alias)
        {
            return None;
        }
        Some(Call {
            target,
            returned: ret,
        })
    }
}
