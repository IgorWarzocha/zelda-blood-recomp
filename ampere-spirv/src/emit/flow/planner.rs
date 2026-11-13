//! Single-entry natural intervals, screened against the reachable guest edges.
use super::{Inst, Node};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
struct Loop {
    header: usize,
    latch: usize,
}

impl Loop {
    fn contains(self, index: usize) -> bool {
        self.header <= index && index <= self.latch
    }
    fn end(self) -> usize {
        self.latch + 1
    }
}

fn successors(instructions: &[Inst], index: usize) -> Option<Vec<usize>> {
    let next = index + 1;
    let edges = match instructions[index] {
        Inst::Indirect { .. } => return None,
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
        Inst::Exit { condition, .. } if !condition.is_always() => return None,
        Inst::Exit { guard, .. } | Inst::Kill { guard } => {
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

pub(in crate::emit) fn plan(instructions: &[Inst]) -> Option<(Vec<Node>, bool)> {
    let mut edges = BTreeMap::new();
    let mut pending = vec![0];
    while let Some(index) = pending.pop() {
        if index == instructions.len() || edges.contains_key(&index) {
            continue;
        }
        let next = successors(instructions, index)?;
        pending.extend(next.iter().copied());
        edges.insert(index, next);
    }
    let mut loops = BTreeMap::new();
    for (&latch, next) in &edges {
        for &header in next.iter().filter(|&&target| target <= latch) {
            if !matches!(instructions[latch], Inst::Branch { guard, .. } if guard.is_always())
                || loops.insert(header, Loop { header, latch }).is_some()
            {
                return None;
            }
        }
    }
    let intervals: Vec<_> = loops.values().copied().collect();
    for (ordinal, &interval) in intervals.iter().enumerate() {
        for other in intervals.iter().skip(ordinal + 1) {
            if other.header <= interval.latch && other.latch > interval.latch {
                return None;
            }
        }
        let mut exits = false;
        for (&source, next) in &edges {
            for &target in next {
                if !interval.contains(source)
                    && interval.contains(target)
                    && target != interval.header
                {
                    return None;
                }
                if interval.contains(source) && !interval.contains(target) {
                    if target != interval.end() {
                        return None;
                    }
                    exits = true;
                }
            }
        }
        // Closed infinite loops and nonlocal exits retain the explicit dispatcher.
        if !exits {
            return None;
        }
    }
    region(instructions, &edges, &loops, 0, instructions.len(), None)
}

fn region(
    instructions: &[Inst],
    edges: &BTreeMap<usize, Vec<usize>>,
    loops: &BTreeMap<usize, Loop>,
    mut at: usize,
    end: usize,
    active: Option<Loop>,
) -> Option<(Vec<Node>, bool)> {
    let mut nodes = Vec::new();
    while at < end {
        if !edges.contains_key(&at) {
            at += 1;
            continue;
        }
        if let Some(&interval) = loops.get(&at) {
            if active.is_none_or(|outer| outer.header != at) {
                if interval.latch >= end {
                    return None;
                }
                let (body, falls) = region(
                    instructions,
                    edges,
                    loops,
                    at,
                    interval.latch,
                    Some(interval),
                )?;
                nodes.push(Node::Loop {
                    latch: interval.latch,
                    body,
                    falls,
                });
                at = interval.end();
                continue;
            }
        }
        match instructions[at] {
            Inst::Branch { target, guard } => {
                if active.is_some_and(|interval| target == interval.end()) {
                    nodes.push(Node::Break { index: at, guard });
                    if guard.is_always() {
                        return Some((nodes, false));
                    }
                    at += 1;
                    continue;
                }
                if target <= at || target > end {
                    return None;
                }
                if guard.is_always() {
                    at = target;
                    continue;
                }
                let (body, falls) = region(instructions, edges, loops, at + 1, target, active)?;
                nodes.push(Node::Skip {
                    index: at,
                    guard,
                    body,
                    falls,
                });
                at = target;
            }
            Inst::Indirect { .. } => return None,
            Inst::Exit { guard, .. } | Inst::Kill { guard } => {
                nodes.push(if matches!(instructions[at], Inst::Exit { .. }) {
                    Node::Exit { index: at, guard }
                } else {
                    Node::Kill { index: at, guard }
                });
                if guard.is_always() {
                    return Some((nodes, false));
                }
                at += 1;
            }
            _ => {
                nodes.push(Node::Instruction(at));
                at += 1;
            }
        }
    }
    Some((nodes, true))
}
