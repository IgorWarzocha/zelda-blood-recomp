//! Source-CFG facts, independent of the emitter's dispatcher block splitting.
//! Joins retain possible producers from every incoming edge; resource expressions
//! remain candidates, not proof of executed accesses or complete coverage.
use super::*;
use crate::interface::Rebinding;
use std::collections::VecDeque;
mod graph;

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
        let (mut changed, prior, mut incoming) = self.scalars.merge(&other.scalars);
        self.rebind_origins(prior);
        changed |= self.indices.merge(&other.indices, true, |a, b| {
            let mut value = *a;
            value.merge(b).then_some(value)
        });
        changed |= merge_origins(&mut self.origins, &other.origins, &mut incoming);
        changed |= merge_origins(&mut self.uniform, &other.uniform, &mut incoming);
        for (a, b) in self.carries.iter_mut().zip(&other.carries) {
            changed |= merge_origins(a, b, &mut incoming);
        }
        changed
    }
}

pub(super) fn analyze(
    words: &[Word],
    instructions: &[Inst],
    dispatch: &crate::blocks::Plan,
    calls: Option<&BTreeMap<usize, crate::blocks::Call>>,
    driver: DriverLayout,
) -> consumer::Facts {
    if instructions.is_empty() {
        return consumer::Facts::new(driver);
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
    let mut facts = consumer::Facts::new(driver);
    for (block, state) in incoming.into_iter().enumerate() {
        let mut state = state.unwrap();
        if let Some(bound) = &bounds[block] {
            let rebinding = state.scalars.pin_bounds(bound);
            state.rebind_origins(rebinding);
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
                let rebinding = state.scalars.pin_bounds(bound);
                state.rebind_origins(rebinding);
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
                if let Some((guard, truth)) = branch {
                    let rebinding = edge.scalars.edge(guard, truth);
                    edge.rebind_origins(rebinding);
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
    // Block entry initializes only unknown words; no old witness can rename.
    state.scalars.enter_block();
    let mut index = range.start;
    while index < range.end {
        let mut instruction = instructions[index];
        let guard = instruction.take_guard();
        let before = (!guard.is_always()).then(|| state.clone());
        if before.is_some() {
            let rebinding = state.scalars.edge(guard, true);
            state.rebind_origins(rebinding);
        }
        loop {
            if let Some(facts) = facts.as_deref_mut()
                && let Some(value) = state.scalars.image_handle(index, words[index])
            {
                facts.image_handles.push(value);
            }
            let loaded = state
                .scalars
                .image_load(index, words, &state.origins, &state.uniform);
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
            let rebinding = state.scalars.forget_modified_ranges(&before.scalars);
            state.rebind_origins(rebinding);
        }
    }
}

// Carried pointer offsets follow the same current-value names as path facts.
fn rebound(origins: &Origins, rebinding: &mut Rebinding) -> Option<Origins> {
    if rebinding.is_empty() {
        return None;
    }
    let mut result: Option<Origins> = None;
    for (origin_index, origin) in origins.0.iter().enumerate() {
        if let Some(delta) = &origin.delta {
            for (term_index, term) in delta.terms.iter().enumerate() {
                if term.contains_range()
                    && let Some(rebound) = rebinding.apply(term)
                    && rebound.runtime_identity() != term.runtime_identity()
                {
                    let changed = result.get_or_insert_with(|| origins.clone());
                    changed.0[origin_index]
                        .delta
                        .as_mut()
                        .unwrap()
                        .terms
                        .replace(term_index, rebound);
                }
            }
        }
    }
    result
}

fn merge_origins<const PAGES: usize, const WORDS: usize>(
    bank: &mut Bank<Origins, PAGES, WORDS>,
    incoming: &Bank<Origins, PAGES, WORDS>,
    rebinding: &mut Rebinding,
) -> bool {
    bank.merge(incoming, rebinding.is_empty(), |a, b| {
        a.joined(rebound(b, rebinding).as_ref().unwrap_or(b))
    })
}

impl State {
    fn rebind_origins(&mut self, mut rebinding: Rebinding) {
        if rebinding.is_empty() {
            return;
        }
        self.origins
            .update(|_, origins| rebound(origins, &mut rebinding));
        self.uniform
            .update(|_, origins| rebound(origins, &mut rebinding));
        for bank in &mut self.carries {
            bank.update(|_, origins| rebound(origins, &mut rebinding));
        }
    }
}
