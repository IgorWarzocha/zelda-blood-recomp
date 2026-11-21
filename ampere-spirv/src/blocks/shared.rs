//! Subgroup ordering for one warp's shared memory.
//!
//! The guest runs a warp's shared stores and later loads in order. Vulkan
//! makes another lane's store visible to this lane's load only through a
//! control barrier. Pending stores move across branch edges and loop
//! backedges. A divergent split hoists the barrier to the point every lane
//! still reaches when the arms only consume that earlier store.
use super::{Call, Plan, Term};
use crate::instruction::Word;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct BarrierSites(Arc<[usize]>);

impl BarrierSites {
    pub(crate) fn contains(&self, index: &usize) -> bool {
        self.0.binary_search(index).is_ok()
    }

    pub(crate) fn intersects(&self, first: usize, last: usize) -> bool {
        self.0
            .get(self.0.partition_point(|&site| site < first))
            .is_some_and(|&site| site <= last)
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        (self.0.len() + 2).saturating_mul(std::mem::size_of::<usize>())
    }
}

impl From<BTreeSet<usize>> for BarrierSites {
    fn from(sites: BTreeSet<usize>) -> Self {
        Self(sites.into_iter().collect())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Touch {
    None,
    Store,
    Load,
    Atomic,
    Sync,
}

enum Edges {
    Some(Vec<usize>),
    All,
}

/// Load sites that need a barrier immediately before them, and divergent
/// terminators that need one immediately before the split.
pub(crate) fn barriers(
    words: &[Word],
    planned: &Plan,
    calls: Option<&BTreeMap<usize, Call>>,
) -> (BarrierSites, BarrierSites) {
    if words.is_empty() {
        return (BTreeSet::new().into(), BTreeSet::new().into());
    }
    let proven = calls.map(|calls| calls.keys().map(|call| call + 1).collect());
    let blocks: Vec<_> = planned
        .steps
        .iter()
        .map(|step| (step.index, step.body_end, step.term))
        .collect();
    let leaders: BTreeMap<usize, usize> = blocks
        .iter()
        .enumerate()
        .map(|(ordinal, (start, _, _))| (*start, ordinal))
        .collect();
    let edges: Vec<Edges> = blocks
        .iter()
        .map(|(_, end, term)| {
            edges_from(
                *term,
                &leaders,
                &proven,
                planned
                    .constant_targets
                    .as_ref()
                    .and_then(|targets| targets.at(*end)),
            )
        })
        .collect();
    let wants = wants_sync(words, &blocks, &edges);
    let (incoming, seen) = propagate(words, &blocks, &edges, &wants);
    let mut loads = BTreeSet::new();
    let mut splits = BTreeSet::new();
    for (ordinal, &(start, end, term)) in blocks.iter().enumerate() {
        if !seen[ordinal] {
            continue;
        }
        let (pending, sites) = walk(words, start, end, incoming[ordinal]);
        loads.extend(sites);
        if pending
            && splits_lanes(term, &edges[ordinal])
            && successor_wants(&edges[ordinal], &wants)
        {
            splits.insert(end);
        }
    }
    (loads.into(), splits.into())
}

fn touch(word: Word) -> Touch {
    match word.opcode() {
        0x388 | 0x988 | 0xfae => Touch::Store,
        0x984 | 0x83b => Touch::Load,
        0x38c | 0x38d | 0xf8c => Touch::Atomic,
        // Full unpredicated BAR.SYNC. A memory fence does not publish one
        // lane's shared store to the other lanes.
        0xb1d if word.predicate() == 7 && word.word(1) == 0 && word.word(2) & !0x10000 == 0 => {
            Touch::Sync
        }
        _ => Touch::None,
    }
}

fn walk(words: &[Word], start: usize, end: usize, mut pending: bool) -> (bool, Vec<usize>) {
    let mut loads = Vec::new();
    for index in start..end {
        match touch(words[index]) {
            Touch::None => {}
            Touch::Load => {
                if pending {
                    loads.push(index);
                    pending = false;
                }
            }
            Touch::Atomic => {
                if pending {
                    loads.push(index);
                }
                pending = true;
            }
            Touch::Store => pending = true,
            Touch::Sync => pending = false,
        }
    }
    (pending, loads)
}

fn wants_entry(words: &[Word], start: usize, end: usize) -> bool {
    for index in start..end {
        match touch(words[index]) {
            Touch::None => {}
            Touch::Load | Touch::Atomic => return true,
            Touch::Store | Touch::Sync => return false,
        }
    }
    false
}

fn passes(words: &[Word], start: usize, end: usize) -> bool {
    (start..end).all(|index| matches!(touch(words[index]), Touch::None))
}

fn wants_sync(words: &[Word], blocks: &[(usize, usize, Term)], edges: &[Edges]) -> Vec<bool> {
    let count = blocks.len();
    let mut wants = vec![false; count];
    let mut queue = VecDeque::new();
    for (ordinal, &(start, end, _)) in blocks.iter().enumerate() {
        if wants_entry(words, start, end) {
            wants[ordinal] = true;
            queue.push_back(ordinal);
        }
    }
    let mut predecessors = vec![Vec::new(); count];
    let mut fans = Vec::new();
    for (ordinal, edge) in edges.iter().enumerate() {
        match edge {
            Edges::Some(next) => {
                for &succ in next {
                    predecessors[succ].push(ordinal);
                }
            }
            Edges::All => fans.push(ordinal),
        }
    }
    if !fans.is_empty() {
        for preds in &mut predecessors {
            preds.extend_from_slice(&fans);
        }
    }
    while let Some(block) = queue.pop_front() {
        for &pred in &predecessors[block] {
            let (start, end, _) = blocks[pred];
            if passes(words, start, end) && !wants[pred] {
                wants[pred] = true;
                queue.push_back(pred);
            }
        }
    }
    wants
}

fn propagate(
    words: &[Word],
    blocks: &[(usize, usize, Term)],
    edges: &[Edges],
    wants: &[bool],
) -> (Vec<bool>, Vec<bool>) {
    let count = blocks.len();
    let mut incoming = vec![false; count];
    let mut outgoing = vec![false; count];
    let mut seen = vec![false; count];
    let mut queued = vec![false; count];
    let mut queue = VecDeque::new();
    if count > 0 {
        queue.push_back(0);
        queued[0] = true;
    }
    while let Some(block) = queue.pop_front() {
        queued[block] = false;
        let (start, end, term) = blocks[block];
        let (mut pending, _) = walk(words, start, end, incoming[block]);
        if pending && splits_lanes(term, &edges[block]) && successor_wants(&edges[block], wants) {
            pending = false;
        }
        let first = !seen[block];
        seen[block] = true;
        if !first && pending == outgoing[block] {
            continue;
        }
        outgoing[block] = pending;
        each_successor(&edges[block], count, |succ| {
            let enter = incoming[succ] || pending;
            let changed = enter != incoming[succ];
            incoming[succ] = enter;
            if (changed || !seen[succ]) && !queued[succ] {
                queue.push_back(succ);
                queued[succ] = true;
            }
        });
    }
    (incoming, seen)
}

fn splits_lanes(term: Term, edges: &Edges) -> bool {
    let many = match edges {
        Edges::All => true,
        Edges::Some(next) => next
            .first()
            .is_some_and(|first| next.iter().any(|target| target != first)),
    };
    match term {
        Term::Fall(_) => false,
        Term::Exit {
            guard, condition, ..
        } => !guard.is_always() || !condition.is_always(),
        Term::Jump { guard, .. } => !guard.is_always(),
        Term::Kill { guard, .. } => !guard.is_always(),
        Term::Indirect { guard, .. } => many || !guard.is_always(),
    }
}

fn successor_wants(edges: &Edges, wants: &[bool]) -> bool {
    match edges {
        Edges::All => wants.iter().any(|want| *want),
        Edges::Some(next) => next.iter().any(|succ| wants[*succ]),
    }
}

fn each_successor(edges: &Edges, count: usize, mut visit: impl FnMut(usize)) {
    match edges {
        Edges::Some(next) => {
            for &succ in next {
                visit(succ);
            }
        }
        Edges::All => {
            for succ in 0..count {
                visit(succ);
            }
        }
    }
}

fn edges_from(
    term: Term,
    leaders: &BTreeMap<usize, usize>,
    proven: &Option<BTreeSet<usize>>,
    constant_targets: Option<&[usize]>,
) -> Edges {
    let at = |pc: usize| leaders.get(&pc).copied();
    match term {
        Term::Fall(next) => Edges::Some(at(next).into_iter().collect()),
        Term::Exit {
            guard,
            condition,
            fall,
        } => Edges::Some(if guard.is_always() && condition.is_always() {
            Vec::new()
        } else {
            at(fall).into_iter().collect()
        }),
        Term::Kill { guard, fall } => Edges::Some(if guard.is_always() {
            Vec::new()
        } else {
            at(fall).into_iter().collect()
        }),
        Term::Jump {
            target,
            fall,
            guard,
        } => {
            let mut next = Vec::new();
            if let Some(block) = at(target) {
                next.push(block);
            }
            if !guard.is_always()
                && let Some(block) = at(fall)
            {
                next.push(block);
            }
            Edges::Some(next)
        }
        Term::Indirect { guard, fall, .. } => {
            let mut next: Vec<usize> = match constant_targets {
                Some(targets) => targets.iter().filter_map(|pc| at(*pc)).collect(),
                None => {
                    let Some(returns) = proven else {
                        return Edges::All;
                    };
                    returns.iter().filter_map(|pc| at(*pc)).collect()
                }
            };
            if !guard.is_always()
                && let Some(block) = at(fall)
            {
                next.push(block);
            }
            Edges::Some(next)
        }
    }
}
