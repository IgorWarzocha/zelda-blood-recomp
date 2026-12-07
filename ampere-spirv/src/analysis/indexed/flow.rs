//! Source-CFG facts for SSBO pointer provenance, independent of dispatcher splitting.
use super::*;
use std::collections::VecDeque;
mod graph;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct State {
    pub indices: Bank<Indices>,
    pub origins: Bank<Origins>,
    pub uniform: Bank<Origins>,
    pub carries: [Bank<Origins, 1, 7>; 2],
}

impl Default for State {
    fn default() -> Self {
        Self {
            indices: Bank::default(),
            origins: Bank::default(),
            uniform: Bank::default(),
            carries: std::array::from_fn(|_| Bank::default()),
        }
    }
}

impl State {
    fn merge(&mut self, other: &Self) -> bool {
        let mut changed = self.indices.merge(&other.indices, true, |a, b| {
            let mut value = *a;
            value.merge(b).then_some(value)
        });
        changed |= merge_origins(&mut self.origins, &other.origins);
        changed |= merge_origins(&mut self.uniform, &other.uniform);
        for (a, b) in self.carries.iter_mut().zip(&other.carries) {
            changed |= merge_origins(a, b);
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
    let incoming = propagate(words, instructions, &graph);
    let mut facts = consumer::Facts::new(driver);
    for (block, state) in incoming.into_iter().enumerate() {
        let mut state = state.unwrap();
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
            incoming[block] = Some(Box::<State>::default());
            pending.push_back(block);
            queued[block] = true;
        }
    }
    loop {
        if pending.is_empty() {
            let Some(seed) = incoming.iter().position(Option::is_none) else {
                break;
            };
            incoming[seed] = Some(Box::<State>::default());
            pending.push_back(seed);
            queued[seed] = true;
        }
        while let Some(block) = pending.pop_front() {
            queued[block] = false;
            let mut state = incoming[block].as_ref().unwrap().as_ref().clone();
            run(
                words,
                instructions,
                &mut state,
                starts[block]..starts[block + 1],
                None,
            );
            let end = starts[block + 1] - 1;
            let successors = graph.successors(block, &instructions[end]);
            let mut output = Some(state);
            let mut successors = successors.into_iter().peekable();
            while let Some((successor, _branch)) = successors.next() {
                let edge = if successors.peek().is_some() {
                    output.as_ref().unwrap().clone()
                } else {
                    output.take().unwrap()
                };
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
    let mut index = range.start;
    while index < range.end {
        let mut instruction = instructions[index];
        let guard = instruction.take_guard();
        let before = (!guard.is_always()).then(|| state.clone());
        loop {
            transfer::step(index, words, instructions, state, facts.as_deref_mut());
            let written = transfer::written_predicates(words[index], &instructions[index]);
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
            state.merge(&before);
        }
    }
}

fn merge_origins<const PAGES: usize, const WORDS: usize>(
    bank: &mut Bank<Origins, PAGES, WORDS>,
    incoming: &Bank<Origins, PAGES, WORDS>,
) -> bool {
    bank.merge(incoming, true, |a, b| a.joined(b))
}
