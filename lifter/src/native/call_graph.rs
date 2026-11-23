//! Closed return-only call DAG, adapted from Echora's transitive summaries
//! ebb8c312 / b6c615b7 (GPL-3.0-or-later; see THIRD_PARTY_NOTICES.md).
use super::{a64::ir::Insn, direct_call_targets, leaf::closed_body};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) const MAX_DEPTH: usize = 32;

#[derive(Default)]
pub struct CallGraph {
    calls: BTreeMap<u64, Option<BTreeSet<u64>>>,
}

impl CallGraph {
    pub fn insert(&mut self, entry: u64, insns: &BTreeMap<u64, Insn>) {
        self.calls.insert(
            entry,
            closed_body(insns).then(|| direct_call_targets(insns).collect()),
        );
    }

    pub(super) fn insert_closed(&mut self, entry: u64, calls: BTreeSet<u64>) {
        self.calls.insert(entry, Some(calls));
    }

    pub(super) fn targets(&self, entry: u64) -> impl Iterator<Item = u64> + '_ {
        self.calls[&entry].iter().flatten().copied()
    }

    /// Definitions precede all their summarized callers. Missing targets and
    /// call cycles never drain, so cannot acquire a transitive summary.
    pub fn closed_order(&self) -> Vec<u64> {
        let mut remaining = BTreeMap::new();
        let mut parents: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        let mut ready = VecDeque::new();
        let mut depths = BTreeMap::new();
        for (&entry, calls) in &self.calls {
            let Some(calls) = calls else { continue };
            remaining.insert(entry, calls.len());
            depths.insert(entry, 0);
            if calls.is_empty() {
                ready.push_back(entry);
            }
            for target in calls {
                parents.entry(*target).or_default().push(entry);
            }
        }
        let mut order = Vec::new();
        while let Some(entry) = ready.pop_front() {
            order.push(entry);
            if let Some(callers) = parents.get(&entry) {
                for caller in callers {
                    let depth = depths[&entry] + 1;
                    let caller_depth = depths.get_mut(caller).unwrap();
                    *caller_depth = (*caller_depth).max(depth);
                    let count = remaining.get_mut(caller).unwrap();
                    *count -= 1;
                    if *count == 0 && depths[caller] <= MAX_DEPTH {
                        ready.push_back(*caller);
                    }
                }
            }
        }
        order
    }
}
