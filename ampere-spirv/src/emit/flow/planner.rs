//! Single-entry natural intervals, screened against the reachable guest edges.
use super::{Epilogue, ExitTails, Inst, Island, IslandBody, Node, OuterBreak};
use crate::blocks::{Call, edges::Edges};
use std::collections::BTreeMap;
use std::sync::Arc;
mod exit;
mod indirect;
mod region;
mod terminal;
use region::region;
mod participation;
type Bodies = BTreeMap<(usize, usize), Arc<Vec<Node>>>;

struct Control<'a> {
    words: &'a [crate::instruction::Word],
    instructions: &'a [Inst],
    calls: &'a BTreeMap<usize, Call>,
    islands: &'a BTreeMap<usize, Island>,
    shared_tails: bool,
    targets: Option<&'a crate::blocks::QualifiedTargets>,
}

#[derive(Clone, Copy)]
struct Loop {
    header: usize,
    latch: usize,
    continues: bool,
    tails: Option<ExitTails>,
    epilogue: Option<Epilogue>,
    outer_break: Option<OuterBreak>,
    scope: bool,
}

impl Loop {
    fn end(self) -> usize {
        self.latch + 1
    }
}

fn successors(control: &Control<'_>, index: usize) -> Option<Vec<usize>> {
    let next = index + 1;
    if let Some(island) = control.islands.get(&index) {
        return Some(vec![island.end]);
    }
    if control.calls.contains_key(&index) {
        return Some(vec![next]);
    }
    let instructions = control.instructions;
    let edges = match instructions[index] {
        Inst::Indirect { .. } => return control.targets?.at(index).map(<[usize]>::to_vec),
        Inst::Branch { target, guard } => {
            if target >= instructions.len() {
                return None;
            }
            if guard.is_always() {
                vec![target]
            } else {
                vec![target, next]
            }
        }
        Inst::Exit { guard, condition } => {
            if guard.is_always() && condition.is_always() {
                Vec::new()
            } else {
                vec![next]
            }
        }
        Inst::Kill { guard } => {
            if guard.is_always() {
                Vec::new()
            } else {
                vec![next]
            }
        }
        _ => vec![next],
    };
    Some(edges)
}

pub(in crate::emit) fn plan(
    words: &[crate::instruction::Word],
    instructions: &[Inst],
    calls: Option<&BTreeMap<usize, Call>>,
    islands: &BTreeMap<usize, Island>,
    shared_tails: bool,
) -> Option<(Vec<Node>, bool)> {
    // Unreachable unknown indirect code must not prevent structuring a
    // reachable direct region. Failed call proofs leave their real edges.
    let empty = BTreeMap::new();
    let control = Control {
        words,
        instructions,
        calls: calls.unwrap_or(&empty),
        islands,
        shared_tails,
        targets: None,
    };
    plan_range(&control, &mut Bodies::new(), 0, instructions.len(), None)
}

pub(in crate::emit) use indirect::qualified;

fn plan_range(
    control: &Control<'_>,
    bodies: &mut Bodies,
    start: usize,
    end: usize,
    active: Option<Loop>,
) -> Option<(Vec<Node>, bool)> {
    let mut edges = BTreeMap::new();
    let mut pending = vec![start];
    while let Some(index) = pending.pop() {
        if index == end || edges.contains_key(&index) {
            continue;
        }
        if index < start || index > end {
            return None;
        }
        let next = successors(control, index)?;
        pending.extend(next.iter().copied());
        edges.insert(index, next);
    }
    let mut loops = BTreeMap::<usize, Loop>::new();
    for (&latch, next) in &edges {
        for &header in next.iter().filter(|&&target| target <= latch) {
            if !matches!(control.instructions[latch], Inst::Branch { .. }) {
                return None;
            }
            loops
                .entry(header)
                .and_modify(|interval| {
                    interval.latch = interval.latch.max(latch);
                    interval.continues = true;
                })
                .or_insert(Loop {
                    header,
                    latch,
                    continues: false,
                    tails: None,
                    epilogue: None,
                    outer_break: None,
                    scope: false,
                });
        }
    }
    let index = Edges::new(
        edges
            .iter()
            .flat_map(|(&source, next)| next.iter().map(move |&target| (source, target))),
    );
    let mut enclosing = Vec::<Loop>::new();
    for interval in loops.values_mut() {
        // Combining several backedges changes which lanes meet at the next
        // iteration. Recover it only for lane-independent source operations.
        // Check original words too: decode erases reconvergence-token Nops.
        if interval.continues
            && ((interval.header..interval.end()).any(|at| {
                !participation::independent_iteration(&control.instructions[at], control.words[at])
            }) || control
                .calls
                .range(interval.header..interval.end())
                .next()
                .is_some()
                || control
                    .islands
                    .range(interval.header..interval.end())
                    .next()
                    .is_some())
        {
            return None;
        }
        while enclosing
            .last()
            .is_some_and(|outer| outer.latch < interval.header)
        {
            enclosing.pop();
        }
        if enclosing
            .last()
            .is_some_and(|outer| interval.latch > outer.latch)
        {
            return None;
        }
        if index
            .incoming
            .query(interval.header + 1..interval.end())
            .outside(interval.header..interval.end())
        {
            return None;
        }
        let enclosing_outer = enclosing.last().copied();
        let outgoing = index.outgoing.query(interval.header..interval.end());
        match outgoing.maximum() {
            Some(exit)
                if exit == interval.end()
                    && !outgoing.outside(interval.header..interval.end() + 1) => {}
            Some(exit) if exit > interval.end() => {
                if let Some(epilogue) =
                    Epilogue::prove(control, &edges, &index, *interval, exit, end)
                {
                    interval.epilogue = Some(epilogue);
                } else if let Some(tails) =
                    ExitTails::prove(control, &edges, &index, *interval, exit, end)
                {
                    interval.tails = Some(tails);
                } else if let Some(outer_break) = OuterBreak::prove(
                    control,
                    &edges,
                    &index,
                    *interval,
                    exit,
                    end,
                    enclosing_outer,
                    active,
                ) {
                    interval.outer_break = Some(outer_break);
                } else {
                    return None;
                }
            }
            // Closed infinite loops and unproved nonlocal exits retain dispatch.
            _ => return None,
        }
        enclosing.push(*interval);
    }
    region(
        control, &edges, &index, &loops, bodies, start, end, active, None,
    )
}
