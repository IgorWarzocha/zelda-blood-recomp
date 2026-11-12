//! Source-CFG facts, independent of the emitter's dispatcher block splitting.
//! Joins retain possible producers from every incoming edge; resource expressions
//! remain candidates, not proof of executed accesses or complete coverage.
use super::*;
use std::collections::{BTreeSet, VecDeque};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct State {
    pub indices: [Indices; 256],
    pub origins: [Origins; 256],
    pub uniform: [Origins; 256],
    pub carries: [[Origins; 7]; 2],
}

impl Default for State {
    fn default() -> Self {
        Self {
            indices: std::array::from_fn(|_| Indices::default()),
            origins: std::array::from_fn(|_| Origins::default()),
            uniform: std::array::from_fn(|_| Origins::default()),
            carries: std::array::from_fn(|_| std::array::from_fn(|_| Origins::default())),
        }
    }
}

impl State {
    fn merge(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for (a, b) in self.indices.iter_mut().zip(&other.indices) {
            changed |= a.merge(b);
        }
        for (a, b) in self
            .origins
            .iter_mut()
            .zip(&other.origins)
            .chain(self.uniform.iter_mut().zip(&other.uniform))
            .chain(
                self.carries
                    .iter_mut()
                    .flatten()
                    .zip(other.carries.iter().flatten()),
            )
        {
            changed |= a.merge(b);
        }
        changed
    }
}

pub(super) fn analyze(words: &[Word], instructions: &[Inst], roots: &mut Vec<IndexedGlobalRoot>) {
    if instructions.is_empty() {
        return;
    }
    let mut leaders = BTreeSet::from([0, instructions.len()]);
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
    let starts: Vec<_> = leaders.into_iter().collect();
    let count = starts.len() - 1;
    let mut block_at = vec![0; instructions.len()];
    for block in 0..count {
        block_at[starts[block]..starts[block + 1]].fill(block);
    }
    let mut incoming: Vec<Option<Box<State>>> = vec![None; count];
    let mut pending = VecDeque::new();
    let mut queued = vec![false; count];
    // Disconnected source regions (including unresolved indirect entries) get
    // unknown entry facts, rather than inheriting a textual predecessor's state.
    loop {
        if pending.is_empty() {
            let Some(seed) = incoming.iter().position(Option::is_none) else {
                break;
            };
            incoming[seed] = Some(Box::default());
            pending.push_back(seed);
            queued[seed] = true;
        }
        while let Some(block) = pending.pop_front() {
            queued[block] = false;
            let mut state = incoming[block].as_ref().unwrap().as_ref().clone();
            for index in starts[block]..starts[block + 1] {
                let predicated = words[index].predicate() != 7 || words[index].bits(15, 1) != 0;
                let before = predicated.then(|| state.clone());
                transfer::step(index, words, instructions, &mut state, roots);
                // Architectural zero registers cannot acquire provenance even
                // when an instruction encodes them as discarded destinations.
                state.origins[255].clear();
                state.indices[255] = Indices::default();
                state.uniform[63].clear();
                if let Some(before) = before {
                    state.merge(&before);
                }
            }
            let end = starts[block + 1] - 1;
            let mut successors = Vec::with_capacity(2);
            match instructions[end] {
                Inst::Branch { target, guard } => {
                    successors.push(block_at[target]);
                    if !guard.is_always() && block + 1 < count {
                        successors.push(block + 1);
                    }
                }
                Inst::Exit { guard } | Inst::Kill { guard } if guard.is_always() => {}
                // Unknown indirect targets cannot establish provenance there.
                Inst::Indirect { guard, .. } if guard.is_always() => {}
                _ if block + 1 < count => successors.push(block + 1),
                _ => {}
            }
            for successor in successors {
                let changed = if let Some(old) = incoming[successor].as_mut() {
                    old.merge(&state)
                } else {
                    incoming[successor] = Some(Box::new(state.clone()));
                    true
                };
                if changed && !queued[successor] {
                    pending.push_back(successor);
                    queued[successor] = true;
                }
            }
        }
    }
}
