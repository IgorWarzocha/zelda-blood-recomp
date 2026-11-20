//! Single-entry natural intervals, screened against the reachable guest edges.
use super::{ExitTails, Inst, Node};
use crate::blocks::{Call, edges::Edges};
use std::collections::BTreeMap;
use std::sync::Arc;
mod tails;
type Bodies = BTreeMap<(usize, usize), Arc<Vec<Node>>>;

#[derive(Clone, Copy)]
struct Loop {
    header: usize,
    latch: usize,
    tails: Option<ExitTails>,
}

impl Loop {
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

pub(in crate::emit) fn plan(
    instructions: &[Inst],
    calls: Option<&BTreeMap<usize, Call>>,
) -> Option<(Vec<Node>, bool)> {
    // Unreachable unknown indirect code must not prevent structuring a
    // reachable direct region. Failed call proofs leave their real edges.
    let empty = BTreeMap::new();
    plan_range(
        instructions,
        calls.unwrap_or(&empty),
        &mut Bodies::new(),
        0,
        instructions.len(),
    )
}

fn plan_range(
    instructions: &[Inst],
    calls: &BTreeMap<usize, Call>,
    bodies: &mut Bodies,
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
                || loops
                    .insert(
                        header,
                        Loop {
                            header,
                            latch,
                            tails: None,
                        },
                    )
                    .is_some()
            {
                return None;
            }
        }
    }
    let index = Edges::new(
        edges
            .iter()
            .flat_map(|(&source, next)| next.iter().map(move |&target| (source, target))),
    );
    let mut enclosing = Vec::<Loop>::new();
    for interval in loops.values_mut() {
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
        enclosing.push(*interval);
        if index
            .incoming
            .query(interval.header + 1..interval.end())
            .outside(interval.header..interval.end())
        {
            return None;
        }
        let outgoing = index.outgoing.query(interval.header..interval.end());
        match outgoing.maximum() {
            Some(exit)
                if exit == interval.end()
                    && !outgoing.outside(interval.header..interval.end() + 1) => {}
            Some(exit) if exit > interval.end() => {
                interval.tails = Some(ExitTails::prove(
                    instructions,
                    &edges,
                    &index,
                    calls,
                    *interval,
                    exit,
                    end,
                )?);
            }
            // Closed infinite loops and unproved nonlocal exits retain dispatch.
            _ => return None,
        }
    }
    region(
        instructions,
        &edges,
        &index,
        &loops,
        calls,
        bodies,
        start,
        end,
        None,
    )
}

fn region(
    instructions: &[Inst],
    edges: &BTreeMap<usize, Vec<usize>>,
    index: &Edges,
    loops: &BTreeMap<usize, Loop>,
    calls: &BTreeMap<usize, Call>,
    bodies: &mut Bodies,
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
                let next = interval.tails.map_or(interval.end(), |tails| tails.join);
                if next > end {
                    return None;
                }
                let (body, falls) = region(
                    instructions,
                    edges,
                    index,
                    loops,
                    calls,
                    bodies,
                    at,
                    interval.latch,
                    Some(interval),
                )?;
                nodes.push(Node::Loop {
                    latch: interval.latch,
                    body,
                    falls,
                    tails: interval.tails,
                });
                at = next;
                continue;
            }
        }
        if let Some(call) = calls.get(&at) {
            let key = (call.target, call.returned);
            let body = if let Some(body) = bodies.get(&key) {
                Arc::clone(body)
            } else {
                let (body, falls) =
                    plan_range(instructions, calls, bodies, call.target, call.returned)?;
                if !falls {
                    return None;
                }
                let body = Arc::new(body);
                bodies.insert(key, Arc::clone(&body));
                body
            };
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
                if let Some(interval) = active
                    && (target == interval.end()
                        || interval
                            .tails
                            .is_some_and(|tails| target == tails.alternate))
                {
                    nodes.push(Node::Break {
                        index: at,
                        guard,
                        alternate: target != interval.end(),
                    });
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
                    && !index.incoming.query(at + 1..join).outside(at..join)
                {
                    let (left, left_falls) = region(
                        instructions,
                        edges,
                        index,
                        loops,
                        calls,
                        bodies,
                        at + 1,
                        target - 1,
                        active,
                    )?;
                    let (right, right_falls) = region(
                        instructions,
                        edges,
                        index,
                        loops,
                        calls,
                        bodies,
                        target,
                        join,
                        active,
                    )?;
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
                let (body, falls) = region(
                    instructions,
                    edges,
                    index,
                    loops,
                    calls,
                    bodies,
                    at + 1,
                    target,
                    active,
                )?;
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
