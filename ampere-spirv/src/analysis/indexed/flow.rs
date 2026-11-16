//! Source-CFG facts, independent of the emitter's dispatcher block splitting.
//! Joins retain possible producers from every incoming edge; resource expressions
//! remain candidates, not proof of executed accesses or complete coverage.
use super::*;
use std::collections::VecDeque;
mod graph;
mod values;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct State {
    pub indices: Bank<Indices>,
    pub origins: Bank<Origins>,
    pub uniform: Bank<Origins>,
    pub carries: [Bank<Origins, 1, 7>; 2],
    pub scalars: scalars::State,
}

impl Default for State {
    fn default() -> Self {
        Self {
            indices: Bank::default(),
            origins: Bank::default(),
            uniform: Bank::default(),
            carries: std::array::from_fn(|_| Bank::default()),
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
        changed |= self.indices.merge(&other.indices, true, |a, b| {
            let mut value = *a;
            value.merge(b).then_some(value)
        });
        changed |= values::merge(&mut self.origins, &other.origins, &incoming_replacements);
        changed |= values::merge(&mut self.uniform, &other.uniform, &incoming_replacements);
        for (a, b) in self.carries.iter_mut().zip(&other.carries) {
            changed |= values::merge(a, b, &incoming_replacements);
        }
        changed
    }
}

pub(super) fn analyze(
    words: &[Word],
    instructions: &[Inst],
    dispatch: &crate::blocks::Plan,
    calls: Option<&BTreeMap<usize, crate::blocks::Call>>,
) -> consumer::Facts {
    if instructions.is_empty() {
        return consumer::Facts::default();
    }
    let graph = graph::Graph::new(instructions, dispatch, calls);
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
    let mut facts = consumer::Facts::default();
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
            Some(&mut facts),
        );
    }
    facts
}

fn propagate(
    words: &[Word],
    instructions: &[Inst],
    graph: &graph::Graph<'_>,
    bounds: &[Option<scalars::State>],
) -> Vec<Option<Box<State>>> {
    let starts = &graph.starts;
    let count = starts.len() - 1;
    let mut incoming: Vec<Option<Box<State>>> = vec![None; count];
    let mut pending = VecDeque::new();
    let mut queued = vec![false; count];
    let track_images = words.iter().any(|word| {
        super::super::image_use(*word, 0)
            .is_some_and(|use_| matches!(use_.handle, ImageHandle::Register { .. }))
    });
    let initial = || {
        let mut state = Box::<State>::default();
        if track_images {
            state.scalars.track_image_handles();
        }
        state
    };
    // An unmodelled indirect target may enter any instruction with unknown
    // producers, including a block also reached by an ordinary known edge.
    if graph.unknown_indirect {
        for block in 0..count {
            incoming[block] = Some(initial());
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
            incoming[seed] = Some(initial());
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
            // Transfer all facts, but do not materialise transient consumers or
            // their scalar extent DAGs. Only converged states supply coverage.
            run(
                words,
                instructions,
                &mut state,
                starts[block]..starts[block + 1],
                None,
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
    mut facts: Option<&mut consumer::Facts>,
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
            if let Some(facts) = facts.as_deref_mut()
                && let Some(value) = state.scalars.image_handle(index, words[index])
            {
                facts.image_handles.push(value);
            }
            let loaded =
                state
                    .scalars
                    .image_load(index, words[index], &state.origins, &state.uniform);
            transfer::step(index, words, instructions, state, facts.as_deref_mut());
            let written = state
                .scalars
                .execute(index, words[index], &instructions[index]);
            state.scalars.publish_image_load(loaded);
            state.origins.reset(255);
            state.indices.set_index(
                255,
                Indices::one(Congruence {
                    stride: 1 << 31,
                    byte: 0,
                }),
            );
            state.uniform.reset(63);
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
