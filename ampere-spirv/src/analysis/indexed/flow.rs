//! Source-CFG facts, independent of the emitter's dispatcher block splitting.
//! Joins retain possible producers from every incoming edge; resource expressions
//! remain candidates, not proof of executed accesses or complete coverage.
use super::*;
use std::collections::VecDeque;
mod graph;
mod values;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct State {
    pub indices: [Indices; 256],
    pub origins: [Origins; 256],
    pub uniform: [Origins; 256],
    pub carries: [[Origins; 7]; 2],
    pub scalars: scalars::State,
}

impl Default for State {
    fn default() -> Self {
        Self {
            indices: std::array::from_fn(|_| Indices::default()),
            origins: std::array::from_fn(|_| Origins::default()),
            uniform: std::array::from_fn(|_| Origins::default()),
            carries: std::array::from_fn(|_| std::array::from_fn(|_| Origins::default())),
            scalars: scalars::State::default(),
        }
    }
}

impl State {
    fn merge(&mut self, other: &Self) -> bool {
        let mut changed = false;
        let before = self.scalars.current_values();
        changed |= self.scalars.merge(&other.scalars);
        let replacements = self.scalars.value_rebindings(&before);
        self.rebind_origins(&replacements);
        let incoming_values = other.scalars.current_values();
        let incoming_replacements = self.scalars.value_rebindings(&incoming_values);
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
            if incoming_replacements.is_empty() {
                changed |= a.merge(b);
            } else {
                let mut incoming = b.clone();
                values::rebind(&mut incoming, &incoming_replacements);
                changed |= a.merge(&incoming);
            }
        }
        changed
    }
}

pub(super) fn analyze(
    words: &[Word],
    instructions: &[Inst],
    roots: &mut Vec<IndexedGlobalRoot>,
) -> (u32, Vec<u32>) {
    if instructions.is_empty() {
        return (0, Vec::new());
    }
    let graph = graph::Graph::new(words, instructions);
    let starts = &graph.starts;
    let count = starts.len() - 1;
    let mut incoming = propagate(words, instructions, &graph, &[]);
    let mut bounds = vec![None; count];
    for (index, instruction) in instructions.iter().enumerate() {
        if let Some(block) = graph.loop_header(index, instruction) {
            bounds[block] = Some(incoming[block].as_ref().unwrap().scalars.clone());
        }
    }
    if bounds.iter().any(Option::is_some) {
        // Replay from source entries with the proved loop domains. First-pass
        // transient singleton counters must not poison later address phis.
        incoming = propagate(words, instructions, &graph, &bounds);
    }
    let mut unresolved = 0;
    let mut covered = Vec::new();
    for (block, state) in incoming.into_iter().enumerate() {
        let mut state = state.unwrap();
        if let Some(bound) = &bounds[block] {
            let before = state.scalars.current_values();
            state.scalars.pin_bounds(bound);
            state.rebind_origins(&state.scalars.value_rebindings(&before));
        }
        run(
            words,
            instructions,
            &mut state,
            starts[block]..starts[block + 1],
            roots,
            &mut unresolved,
            &mut covered,
        );
    }
    (unresolved, covered)
}

fn propagate(
    words: &[Word],
    instructions: &[Inst],
    graph: &graph::Graph,
    bounds: &[Option<scalars::State>],
) -> Vec<Option<Box<State>>> {
    let starts = &graph.starts;
    let count = starts.len() - 1;
    let mut incoming: Vec<Option<Box<State>>> = vec![None; count];
    let mut pending = VecDeque::new();
    let mut queued = vec![false; count];
    // An unmodelled indirect target may enter any instruction with unknown
    // producers, including a block also reached by an ordinary known edge.
    if graph.unknown_indirect {
        for block in 0..count {
            incoming[block] = Some(Box::default());
            pending.push_back(block);
            queued[block] = true;
        }
    }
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
            if let Some(Some(bound)) = bounds.get(block) {
                let before = state.scalars.current_values();
                state.scalars.pin_bounds(bound);
                state.rebind_origins(&state.scalars.value_rebindings(&before));
            }
            // Transient iterations are not coverage evidence. Collect only
            // after incoming facts from every predecessor have converged.
            run(
                words,
                instructions,
                &mut state,
                starts[block]..starts[block + 1],
                &mut Vec::new(),
                &mut 0,
                &mut Vec::new(),
            );
            let end = starts[block + 1] - 1;
            let successors = graph.successors(block, &instructions[end]);
            // Only a split needs two output states. Move the output into the
            // final edge without changing successor/merge order.
            let mut output = Some(state);
            let mut successors = successors.into_iter().peekable();
            while let Some((successor, branch)) = successors.next() {
                let mut edge = if successors.peek().is_some() {
                    output.as_ref().unwrap().clone()
                } else {
                    output.take().unwrap()
                };
                if branch.is_some() {
                    let before = edge.scalars.current_values();
                    edge.scalars.edge(branch);
                    edge.rebind_origins(&edge.scalars.value_rebindings(&before));
                }
                let changed = if let Some(old) = incoming[successor].as_mut() {
                    old.merge(&edge)
                } else {
                    incoming[successor] = Some(Box::new(edge));
                    true
                };
                if changed && !queued[successor] {
                    pending.push_back(successor);
                    queued[successor] = true;
                }
            }
        }
    }
    incoming
}

fn run(
    words: &[Word],
    instructions: &[Inst],
    state: &mut State,
    range: std::ops::Range<usize>,
    roots: &mut Vec<IndexedGlobalRoot>,
    unresolved: &mut u32,
    covered: &mut Vec<u32>,
) {
    let before = state.scalars.current_values();
    state.scalars.enter_block();
    state.rebind_origins(&state.scalars.value_rebindings(&before));
    let mut index = range.start;
    while index < range.end {
        let mut instruction = instructions[index];
        let guard = instruction.take_guard();
        let before = (!guard.is_always()).then(|| state.clone());
        if before.is_some() {
            let values = state.scalars.current_values();
            state.scalars.edge(Some((guard, true)));
            state.rebind_origins(&state.scalars.value_rebindings(&values));
        }
        loop {
            transfer::step(
                index,
                words,
                instructions,
                state,
                roots,
                unresolved,
                covered,
            );
            let written = state
                .scalars
                .execute(index, words[index], &instructions[index]);
            state.origins[255].clear();
            state.indices[255] = Indices::one(Congruence {
                stride: 1 << 31,
                byte: 0,
            });
            state.uniform[63].clear();
            index += 1;
            if before.is_none()
                || index == range.end
                || written[usize::from(guard.uniform)] & (1 << guard.slot) != 0
            {
                break;
            }
            let mut instruction = instructions[index];
            let next = instruction.take_guard();
            if (next.slot, next.negate, next.uniform) != (guard.slot, guard.negate, guard.uniform) {
                break;
            }
        }
        if let Some(before) = before {
            // One unchanged guard selects the whole producer/consumer region.
            // Joining its skipped path after each instruction destroys the
            // correlation between an indexed CB64 load and its guarded use.
            state.merge(&before);
            let values = state.scalars.current_values();
            state.scalars.forget_modified_ranges(&before.scalars);
            state.rebind_origins(&state.scalars.value_rebindings(&values));
        }
    }
}
