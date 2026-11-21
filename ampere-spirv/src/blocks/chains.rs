//! Source-owned proof for direct edges inside fallback block dispatch.
use super::{Call, ConstantTargets, Step, Term};
use crate::instruction::Word;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct Chains(Vec<(usize, usize)>);

impl Chains {
    pub(super) fn prove(
        words: &[Word],
        steps: &[Step],
        calls: Option<&BTreeMap<usize, Call>>,
        targets: Option<&ConstantTargets>,
        boundaries: &[usize],
    ) -> Self {
        if calls.is_none() && targets.is_none() {
            // Every instruction remains a selectable entry when indirect
            // control has no complete source proof.
            return Self::default();
        }
        let mut protected = BTreeSet::from([0]);
        protected.extend(boundaries.iter().copied());
        if let Some(calls) = calls {
            protected.extend(calls.keys().map(|call| call + 1));
        }
        if let Some(targets) = targets {
            protected.extend(targets.entries().iter().copied());
        }
        // Reconvergence carries entries that are not ordinary branch edges.
        // Keep token operations and both sides of every BSSY rendezvous out
        // of chains, including scopes that failed the structured proof.
        for (at, &word) in words.iter().enumerate() {
            if matches!(word.opcode(), 0x941 | 0x942 | 0x945) {
                protect_block(steps, at, &mut protected);
            }
            if word.opcode() == 0x945 {
                let Ok(end) = crate::decode::target_index(at, word, 0x945, words.len()) else {
                    return Self::default();
                };
                protect_block(steps, end, &mut protected);
                if let Some(sync) = end.checked_sub(1) {
                    protect_block(steps, sync, &mut protected);
                }
            }
        }
        let mut incoming = BTreeMap::<usize, Option<usize>>::new();
        let mut edge = |source, target| {
            incoming
                .entry(target)
                .and_modify(|previous| {
                    if *previous != Some(source) {
                        *previous = None;
                    }
                })
                .or_insert(Some(source));
        };
        for step in steps {
            match step.term {
                Term::Fall(next) => edge(step.index, next),
                Term::Exit {
                    guard,
                    condition,
                    fall,
                } => {
                    if !guard.is_always() || !condition.is_always() {
                        edge(step.index, fall);
                    }
                }
                Term::Kill { guard, fall } | Term::Indirect { guard, fall, .. } => {
                    if !guard.is_always() {
                        edge(step.index, fall);
                    }
                    // All possible indirect destinations are protected above.
                    // An indirect predecessor can never certify a direct jump.
                }
                Term::Jump {
                    target,
                    fall,
                    guard,
                } => {
                    edge(step.index, target);
                    if !guard.is_always() {
                        edge(step.index, fall);
                    }
                }
            }
        }
        let leaders: BTreeSet<_> = steps.iter().map(|step| step.index).collect();
        Self(
            steps
                .iter()
                .filter_map(|step| {
                    let Term::Jump { target, guard, .. } = step.term else {
                        return None;
                    };
                    // A chain changes no split, join or iteration. In particular, no
                    // case-to-case edge may become a SPIR-V backedge.
                    (guard.is_always()
                        && target > step.body_end
                        && leaders.contains(&target)
                        && !protected.contains(&step.index)
                        && !protected.contains(&target)
                        && incoming.get(&target) == Some(&Some(step.index)))
                    .then_some((step.index, target))
                })
                .collect(),
        )
    }

    pub(crate) fn successor(&self, source: usize) -> Option<usize> {
        self.0
            .binary_search_by_key(&source, |&(source, _)| source)
            .ok()
            .map(|index| self.0[index].1)
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.0.capacity() * std::mem::size_of::<(usize, usize)>()
    }
}

fn protect_block(steps: &[Step], at: usize, protected: &mut BTreeSet<usize>) {
    if let Some(index) = steps
        .partition_point(|step| step.index <= at)
        .checked_sub(1)
    {
        protected.insert(steps[index].index);
    }
}
