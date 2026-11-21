//! Single-entry natural intervals, screened against the reachable guest edges.
use super::{ExitTails, Inst, Island, IslandBody, Node};
use crate::blocks::{Call, edges::Edges};
use std::collections::BTreeMap;
use std::sync::Arc;
mod indirect;
mod participation;
mod shared_tail;
mod tails;
use shared_tail::ScalarTail;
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
                    control.instructions,
                    &edges,
                    &index,
                    control.calls,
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
        control, &edges, &index, &loops, bodies, start, end, active, None,
    )
}

fn region(
    control: &Control<'_>,
    edges: &BTreeMap<usize, Vec<usize>>,
    index: &Edges,
    loops: &BTreeMap<usize, Loop>,
    bodies: &mut Bodies,
    mut at: usize,
    end: usize,
    active: Option<Loop>,
    fallback: Option<ScalarTail>,
) -> Option<(Vec<Node>, bool)> {
    // A copied tail exits this complete arm. Never accept it inside a child
    // interval whose caller would resume more of that arm afterward.
    let fallback = fallback.filter(|tail| tail.jump == end);
    let instructions = control.instructions;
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
                    control,
                    edges,
                    index,
                    loops,
                    bodies,
                    at,
                    if interval.continues {
                        interval.end()
                    } else {
                        interval.latch
                    },
                    Some(interval),
                    None,
                )?;
                nodes.push(Node::Loop {
                    header: interval.header,
                    latch: interval.latch,
                    continues: interval.continues,
                    body,
                    falls,
                    tails: interval.tails,
                });
                at = next;
                continue;
            }
        }
        if let Some(&island) = control.islands.get(&at) {
            if island.end > end {
                return None;
            }
            if matches!(island.body, IslandBody::Forward) {
                let exit = Loop {
                    header: at + 1,
                    latch: island.end - 2,
                    continues: false,
                    tails: None,
                    scope: true,
                };
                let (body, falls) = plan_range(control, bodies, at + 1, exit.end(), Some(exit))?;
                nodes.push(Node::Scope {
                    start: at,
                    end: island.end,
                    body,
                    falls,
                });
            } else {
                nodes.push(Node::Island { start: at, island });
            }
            at = island.end;
            continue;
        }
        if let Some(call) = control.calls.get(&at) {
            let key = (call.target, call.returned);
            let body = if let Some(body) = bodies.get(&key) {
                Arc::clone(body)
            } else {
                let (body, falls) = plan_range(control, bodies, call.target, call.returned, None)?;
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
                if let Some(tail) = fallback.filter(|tail| target == tail.start) {
                    let right = (tail.start..tail.end).map(Node::Instruction).collect();
                    if guard.is_always() {
                        nodes.extend(right);
                    } else {
                        let (left, left_falls) = region(
                            control,
                            edges,
                            index,
                            loops,
                            bodies,
                            at + 1,
                            end,
                            active,
                            fallback,
                        )?;
                        nodes.push(Node::Diamond {
                            index: at,
                            guard,
                            jump: None,
                            copied_tail_end: None,
                            left,
                            left_falls,
                            right,
                            right_falls: true,
                        });
                    }
                    return Some((nodes, true));
                }
                if active.is_some_and(|interval| interval.continues && target == interval.header) {
                    nodes.push(Node::Continue { index: at, guard });
                    if guard.is_always() {
                        return Some((nodes, false));
                    }
                    at += 1;
                    continue;
                }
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
                    && !control.calls.contains_key(&(target - 1))
                    && join > target
                    && join <= end
                    && !index.incoming.query(at + 1..join).outside(at..join)
                {
                    let mut copied_tail_end = None;
                    let left = region(
                        control,
                        edges,
                        index,
                        loops,
                        bodies,
                        at + 1,
                        target - 1,
                        active,
                        None,
                    );
                    let (left, left_falls) = if let Some(left) = left {
                        left
                    } else {
                        if !control.shared_tails {
                            return None;
                        }
                        let tail = ScalarTail::prove(control, edges, index, at, target, join)?;
                        let left = region(
                            control,
                            edges,
                            index,
                            loops,
                            bodies,
                            at + 1,
                            target - 1,
                            active,
                            Some(tail),
                        )?;
                        copied_tail_end = Some(join);
                        left
                    };
                    let (right, right_falls) = region(
                        control, edges, index, loops, bodies, target, join, active, None,
                    )?;
                    nodes.push(Node::Diamond {
                        index: at,
                        guard,
                        jump: Some(target - 1),
                        copied_tail_end,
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
                    control,
                    edges,
                    index,
                    loops,
                    bodies,
                    at + 1,
                    target,
                    active,
                    fallback,
                )?;
                nodes.push(Node::Skip {
                    index: at,
                    guard,
                    body,
                    falls,
                });
                at = target;
            }
            Inst::Indirect { reg, .. } => {
                let cases = indirect::cases(control, edges, index, loops, bodies, at, end, active)?;
                nodes.push(Node::Switch {
                    index: at,
                    reg,
                    cases,
                });
                return Some((nodes, false));
            }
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
