//! Resource-analysis CFG, sharing the emitter's exact source-control proofs.
//! A failed proof keeps every legal unknown indirect entry, not a guessed edge.
use super::*;
use crate::{blocks, decode::Guard};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Graph<'a> {
    pub starts: Vec<usize>,
    pub block_at: Vec<usize>,
    pub unknown_indirect: bool,
    calls: Option<&'a BTreeMap<usize, blocks::Call>>,
    returns: BTreeMap<usize, Vec<usize>>,
    constant_targets: Option<&'a blocks::ConstantTargets>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(
        instructions: &[Inst],
        dispatch: &'a blocks::Plan,
        calls: Option<&'a BTreeMap<usize, blocks::Call>>,
    ) -> Self {
        let unknown_indirect = dispatch.instruction_dispatch;
        let mut returns = BTreeMap::<usize, Vec<usize>>::new();
        let mut leaders = BTreeSet::from([0, instructions.len()]);
        if unknown_indirect {
            leaders.extend(0..instructions.len());
        }
        if let Some(targets) = &dispatch.constant_targets {
            leaders.extend(targets.entries().iter().copied());
        }
        for (index, instruction) in instructions.iter().enumerate() {
            match instruction {
                Inst::Branch { target, .. } => {
                    leaders.insert(*target);
                    leaders.insert(index + 1);
                }
                Inst::Indirect { .. } | Inst::Exit { .. } | Inst::Kill { .. } => {
                    leaders.insert(index + 1);
                }
                _ => {}
            }
        }
        for (&call, proof) in calls.into_iter().flatten() {
            // A shared callee joins all callers at entry and may return to any
            // proved continuation. This is an overapproximation, not inlining.
            returns.entry(proof.returned).or_default().push(call + 1);
        }
        let starts: Vec<_> = leaders.into_iter().collect();
        let mut block_at = vec![0; instructions.len()];
        for block in 0..starts.len() - 1 {
            block_at[starts[block]..starts[block + 1]].fill(block);
        }
        Self {
            starts,
            block_at,
            unknown_indirect,
            calls,
            returns,
            constant_targets: dispatch.constant_targets.as_ref(),
        }
    }

    pub(super) fn loop_header(&self, index: usize, instruction: &Inst) -> Option<usize> {
        if self.unknown_indirect || self.calls.is_some_and(|calls| calls.contains_key(&index)) {
            return None;
        }
        match instruction {
            Inst::Branch { target, .. } if *target <= index => Some(self.block_at[*target]),
            _ => None,
        }
    }

    pub(super) fn successors(
        &self,
        block: usize,
        instruction: &Inst,
    ) -> Vec<(usize, Option<(Guard, bool)>)> {
        let index = self.starts[block + 1] - 1;
        if let Some(targets) = self.returns.get(&index) {
            return targets
                .iter()
                .filter_map(|&target| self.block_at.get(target).map(|&block| (block, None)))
                .collect();
        }
        if let Some(targets) = self.constant_targets.and_then(|targets| targets.at(index)) {
            return targets
                .iter()
                .map(|&target| (self.block_at[target], None))
                .collect();
        }
        let fall = block + 1;
        let fall_exists = fall + 1 < self.starts.len();
        match *instruction {
            Inst::Branch { target, guard } => {
                let mut edges = vec![(self.block_at[target], guard.edge_fact(true))];
                if !guard.is_always() && fall_exists {
                    edges.push((fall, guard.edge_fact(false)));
                }
                edges
            }
            Inst::Exit { guard, condition } if !condition.is_always() => {
                if fall_exists {
                    vec![(fall, guard.is_always().then_some((condition, false)))]
                } else {
                    Vec::new()
                }
            }
            Inst::Exit { guard, .. } | Inst::Kill { guard }
                if !guard.is_always() && fall_exists =>
            {
                vec![(fall, Some((guard, false)))]
            }
            Inst::Exit { .. } | Inst::Kill { .. } => Vec::new(),
            Inst::Indirect { guard, .. } if guard.is_always() => Vec::new(),
            _ if fall_exists => vec![(fall, None)],
            _ => Vec::new(),
        }
    }
}
