//! Logical edges lent by the source's already-proved call/return owners.
//! A callee return is not unknown control in every unrelated caller region.
use crate::{blocks::Call, decode::Inst};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::emit) struct Procedures<'a> {
    calls: &'a BTreeMap<usize, Call>,
    returns: BTreeSet<usize>,
}

impl<'a> Procedures<'a> {
    /// The caller supplies blocks::calls' complete proof. Unknown indirects
    /// never reach this recovery boundary.
    pub(in crate::emit) fn new(calls: &'a BTreeMap<usize, Call>) -> Self {
        Self {
            calls,
            returns: calls.values().map(|call| call.returned).collect(),
        }
    }

    pub(super) fn call(&self, at: usize) -> bool {
        self.calls.contains_key(&at)
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = usize> + '_ {
        std::iter::once(0).chain(self.calls.values().map(|call| call.target))
    }

    pub(super) fn successors(&self, instruction: &Inst, at: usize) -> [Option<usize>; 2] {
        if self.call(at) {
            return [Some(at + 1), None];
        }
        if self.returns.contains(&at) {
            return [None, None];
        }
        match *instruction {
            Inst::Branch { target, guard } => {
                [Some(target), (!guard.is_always()).then_some(at + 1)]
            }
            Inst::Exit { guard, condition } => [
                (!(guard.is_always() && condition.is_always())).then_some(at + 1),
                None,
            ],
            Inst::Kill { guard } => [(!guard.is_always()).then_some(at + 1), None],
            Inst::Indirect { .. } => [None, None],
            _ => [Some(at + 1), None],
        }
    }
}
