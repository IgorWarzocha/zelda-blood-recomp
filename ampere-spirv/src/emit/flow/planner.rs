//! Single-entry natural intervals, screened against the reachable guest edges.
use super::{Inst, Node};
use crate::{
    blocks::{self, Call},
    instruction::Word,
};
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

fn successors(
    instructions: &[Inst],
    calls: &BTreeMap<usize, Call>,
    index: usize,
) -> Option<Vec<usize>> {
    let next = index + 1;
    if calls.contains_key(&index) {
        return Some(vec![next]);
    }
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

pub(in crate::emit) fn plan(words: &[Word], instructions: &[Inst]) -> Option<(Vec<Node>, bool)> {
    // Unreachable unknown indirect code must not prevent structuring a
    // reachable direct region. Failed call proofs leave their real edges.
    let calls = blocks::calls(words, instructions).unwrap_or_default();
    plan_range(instructions, &calls, 0, instructions.len())
}

fn plan_range(
    instructions: &[Inst],
    calls: &BTreeMap<usize, Call>,
    start: usize,
    end: usize,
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
        let next = successors(instructions, calls, index)?;
        pending.extend(next.iter().copied());
        edges.insert(index, next);
    }
    let mut loops = BTreeMap::new();
    for (&latch, next) in &edges {
        for &header in next.iter().filter(|&&target| target <= latch) {
            if !matches!(instructions[latch], Inst::Branch { .. })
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
    region(instructions, &edges, &loops, calls, start, end, None)
}

fn region(
    instructions: &[Inst],
    edges: &BTreeMap<usize, Vec<usize>>,
    loops: &BTreeMap<usize, Loop>,
    calls: &BTreeMap<usize, Call>,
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
                    calls,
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
        if let Some(call) = calls.get(&at) {
            let (body, falls) = plan_range(instructions, calls, call.target, call.returned)?;
            if !falls {
                return None;
            }
            nodes.push(Node::Call {
                index: at,
                returned: call.returned,
                body,
            });
            at += 1;
            continue;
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
                // A forward conditional plus a trailing forward jump is an
                // if/else diamond. Its arms must be closed intervals so no
                // legal guest entry disappears when the PC edge is removed.
                if target > at + 1
                    && target < end
                    && let Inst::Branch {
                        target: join,
                        guard: jump_guard,
                    } = instructions[target - 1]
                    && jump_guard.is_always()
                    && !calls.contains_key(&(target - 1))
                    && join > target
                    && join <= end
                    && edges.iter().all(|(&source, next)| {
                        (at..join).contains(&source)
                            || next.iter().all(|&dest| dest <= at || dest >= join)
                    })
                {
                    let (left, left_falls) = region(
                        instructions,
                        edges,
                        loops,
                        calls,
                        at + 1,
                        target - 1,
                        active,
                    )?;
                    let (right, right_falls) =
                        region(instructions, edges, loops, calls, target, join, active)?;
                    nodes.push(Node::Diamond {
                        index: at,
                        guard,
                        jump: target - 1,
                        left,
                        left_falls,
                        right,
                        right_falls,
                    });
                    if !left_falls && !right_falls {
                        return Some((nodes, false));
                    }
                    at = join;
                    continue;
                }
                let (body, falls) =
                    region(instructions, edges, loops, calls, at + 1, target, active)?;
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
                let condition = if let Inst::Exit { condition, .. } = instructions[at] {
                    condition
                } else {
                    super::Guard::always()
                };
                nodes.push(if matches!(instructions[at], Inst::Exit { .. }) {
                    Node::Exit {
                        index: at,
                        guard,
                        condition,
                    }
                } else {
                    Node::Kill { index: at, guard }
                });
                if guard.is_always() && condition.is_always() {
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
