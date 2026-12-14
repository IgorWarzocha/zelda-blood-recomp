//! Build nested regions from already proved reachable edges and loop owners.
use super::*;
use crate::decode::{Alu, Dest, Operand, Val};

pub(super) fn region(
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
                if let Some(outer_break) = interval.outer_break {
                    let enclosing_matches = active.is_some_and(|enclosing| {
                        if outer_break.enclosing_alternate {
                            enclosing
                                .tails
                                .is_some_and(|t| t.alternate == outer_break.enclosing_target)
                                || enclosing
                                    .outer_break
                                    .is_some_and(|o| o.target == outer_break.enclosing_target)
                        } else {
                            enclosing.end() == outer_break.enclosing_target
                        }
                    });
                    if !enclosing_matches {
                        return None;
                    }
                }
                let next = interval.epilogue.map_or_else(
                    || {
                        interval.tails.map_or_else(
                            || {
                                interval
                                    .outer_break
                                    .map_or(interval.end(), |outer| outer.next_pc)
                            },
                            |tails| tails.alt_end,
                        )
                    },
                    |tail| tail.end,
                );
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
                    epilogue: interval.epilogue,
                    outer_break: interval.outer_break,
                });
                at = next;
                continue;
            }
        }
        if let Some(island) = control.islands.get(&at) {
            if island.end > end {
                return None;
            }
            if matches!(island.body, IslandBody::Forward) {
                let exit = Loop {
                    header: at + 1,
                    latch: island.end - 2,
                    continues: false,
                    tails: None,
                    epilogue: None,
                    outer_break: None,
                    scope: true,
                };
                let (mut body, falls) = plan_range(control, bodies, at + 1, exit.end(), Some(exit))
                    .or_else(|| {
                        let blocks = super::super::acyclic::prove(
                            control.words,
                            instructions,
                            control.targets,
                            true,
                            at + 1,
                            exit.end(),
                        )?;
                        Some((
                            vec![Node::Acyclic {
                                start: at + 1,
                                end: exit.end(),
                                blocks,
                            }],
                            true,
                        ))
                    })?;
                let compact = super::super::tail_merge::compact(&mut body);
                nodes.push(Node::Scope {
                    start: at,
                    end: island.end,
                    body,
                    falls,
                    compact,
                });
            } else {
                nodes.push(Node::Island {
                    start: at,
                    island: island.clone(),
                });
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
                        || interval.epilogue.is_some_and(|tail| target == tail.end)
                        || interval
                            .tails
                            .is_some_and(|tails| target == tails.alternate)
                        || interval
                            .outer_break
                            .is_some_and(|outer| target == outer.target))
                {
                    nodes.push(Node::Break {
                        index: at,
                        guard,
                        alternate: target != interval.end(),
                        tail: None,
                    });
                    if guard.is_always() {
                        return Some((nodes, false));
                    }
                    at += 1;
                    continue;
                }
                if let Some(interval) = active
                    && interval.scope
                    && interval.epilogue.is_none()
                    && interval.tails.is_none()
                    && interval.outer_break.is_none()
                    && target > end
                    && target < interval.end()
                    && let Some((tail_start, tail_end)) =
                        prove_scope_tail(control, edges, target, interval.end())
                {
                    nodes.push(Node::Break {
                        index: at,
                        guard,
                        alternate: false,
                        tail: Some((tail_start, tail_end)),
                    });
                    if guard.is_always() {
                        return Some((nodes, false));
                    }
                    at += 1;
                    continue;
                }
                if target > end
                    && control.shared_tails
                    && let Some(exit) = terminal::prove(control, index, at, target)
                {
                    nodes.push(Node::Terminal {
                        index: at,
                        guard,
                        start: target,
                        exit,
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
                    let right = left.as_ref().and_then(|_| {
                        region(
                            control, edges, index, loops, bodies, target, join, active, None,
                        )
                    });
                    if let (Some((left, left_falls)), Some((right, right_falls))) = (left, right) {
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
                    // A self-contained private forward multi-exit diamond
                    // (e.g. if/else-if chain where interior branches jump
                    // straight to `join`) structures via a single-pass scope
                    // whose break target is `join`.
                    if !active.is_some_and(|l| l.scope && l.end() == join)
                        && can_single_pass_scope(control, index, at, join)
                    {
                        let scope_loop = Loop {
                            header: at,
                            latch: join - 1,
                            continues: false,
                            tails: None,
                            epilogue: None,
                            outer_break: None,
                            scope: true,
                        };
                        if let Some((body, falls)) = region(
                            control,
                            edges,
                            index,
                            loops,
                            bodies,
                            at,
                            join,
                            Some(scope_loop),
                            None,
                        ) {
                            nodes.push(Node::SinglePass {
                                start: at,
                                end: join,
                                body,
                                falls,
                            });
                            at = join;
                            continue;
                        }
                        if control.calls.range(at..join).next().is_none()
                            && control.islands.range(at..join).next().is_none()
                            && let Some(blocks) = super::super::acyclic::prove(
                                control.words,
                                instructions,
                                control.targets,
                                false,
                                at,
                                join,
                            )
                        {
                            nodes.push(Node::Acyclic {
                                start: at,
                                end: join,
                                blocks,
                            });
                            at = join;
                            continue;
                        }
                    }
                    if !control.shared_tails {
                        if let Some((node, next)) = try_router(
                            control, edges, index, loops, bodies, at, target, end, active,
                        ) {
                            nodes.push(node);
                            at = next;
                            continue;
                        }
                        return None;
                    }
                    if let Some(tail) = ScalarTail::prove(control, edges, index, at, target, join)
                        && let Some((left, left_falls)) = region(
                            control,
                            edges,
                            index,
                            loops,
                            bodies,
                            at + 1,
                            target - 1,
                            active,
                            Some(tail),
                        )
                    {
                        copied_tail_end = Some(join);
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
                    if let Some((node, next)) = try_router(
                        control, edges, index, loops, bodies, at, target, end, active,
                    ) {
                        nodes.push(node);
                        at = next;
                        continue;
                    }
                    return None;
                }
                let Some((body, falls)) = region(
                    control,
                    edges,
                    index,
                    loops,
                    bodies,
                    at + 1,
                    target,
                    active,
                    fallback,
                ) else {
                    if let Some(join) = index.outgoing.query(at..target).maximum()
                        && join > target
                        && join <= end
                        && !active.is_some_and(|l| l.scope && l.end() == join)
                        && can_single_pass_scope(control, index, at, join)
                    {
                        let scope_loop = Loop {
                            header: at,
                            latch: join - 1,
                            continues: false,
                            tails: None,
                            epilogue: None,
                            outer_break: None,
                            scope: true,
                        };
                        if let Some((body, falls)) = region(
                            control,
                            edges,
                            index,
                            loops,
                            bodies,
                            at,
                            join,
                            Some(scope_loop),
                            None,
                        ) {
                            nodes.push(Node::SinglePass {
                                start: at,
                                end: join,
                                body,
                                falls,
                            });
                            at = join;
                            continue;
                        }
                    }
                    if let Some((node, next)) = try_router(
                        control, edges, index, loops, bodies, at, target, end, active,
                    ) {
                        nodes.push(node);
                        at = next;
                        continue;
                    }
                    return None;
                };
                nodes.push(Node::Skip {
                    index: at,
                    guard,
                    body,
                    falls,
                });
                at = target;
            }
            Inst::Indirect { reg, uniform, .. } => {
                let (cases, join, merge_here) = indirect::cases(
                    control, edges, index, loops, bodies, at, end, active, uniform,
                )?;
                nodes.push(Node::Switch {
                    index: at,
                    reg,
                    uniform,
                    cases,
                    merge_here,
                });
                if merge_here {
                    at = join;
                    continue;
                }
                return Some((nodes, false));
            }
            Inst::Exit { guard, .. } | Inst::Kill { guard } => {
                let condition = if let Inst::Exit { condition, .. } = instructions[at] {
                    condition
                } else {
                    crate::decode::Guard::always()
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

// A register-only right arm shared by early exits from the left arm.
#[derive(Clone, Copy)]
pub(super) struct ScalarTail {
    pub jump: usize,
    pub start: usize,
    pub end: usize,
}

impl ScalarTail {
    fn prove(
        control: &Control<'_>,
        edges: &BTreeMap<usize, Vec<usize>>,
        index: &Edges,
        split: usize,
        start: usize,
        end: usize,
    ) -> Option<Self> {
        if index.incoming.query(start + 1..end).outside(start..end)
            || control.calls.range(start..end).next().is_some()
            || control.islands.range(start..end).next().is_some()
            || (start..end).any(|at| {
                !scalar(&control.instructions[at], control.words[at])
                    || !edges
                        .get(&at)
                        .is_some_and(|next| next.as_slice() == [at + 1])
            })
        {
            return None;
        }
        let entries = edges
            .range(split + 1..start - 1)
            .filter(|(_, targets)| targets.contains(&start))
            .count();
        // Static tail copies may grow at most by this original interval's
        // instruction count. Never multiply two unbounded source dimensions.
        if entries == 0 || (end - start).checked_mul(entries)? > end - split {
            return None;
        }
        Some(Self {
            jump: start - 1,
            start,
            end,
        })
    }
}

fn try_router(
    control: &Control<'_>,
    edges: &BTreeMap<usize, Vec<usize>>,
    index: &Edges,
    loops: &BTreeMap<usize, Loop>,
    bodies: &mut Bodies,
    at: usize,
    first_target: usize,
    end: usize,
    active: Option<Loop>,
) -> Option<(Node, usize)> {
    let max_router = end.min(at + 64);
    let start_router = (first_target + 1).min(max_router);
    for router_end in start_router..=max_router {
        if index
            .incoming
            .query(at + 1..router_end)
            .outside(at..router_end)
            || control.calls.range(at..router_end).next().is_some()
            || control.islands.range(at..router_end).next().is_some()
        {
            continue;
        }
        let Some((blocks, targets)) = super::super::acyclic::prove_router(
            control.words,
            control.instructions,
            at,
            router_end,
            end,
        ) else {
            continue;
        };
        let last_target = *targets.last()?;
        // Case A: last target is the join; earlier intervals run under `active`
        // (and may break to `active` or fall through to `last_target`).
        if !index
            .incoming
            .query(router_end..last_target)
            .outside(at..last_target)
        {
            let mut cases = Vec::with_capacity(targets.len());
            let mut ok = true;
            for window in targets.windows(2) {
                let [start, limit] = [window[0], window[1]];
                if index.incoming.query(start + 1..limit).outside(start..limit) {
                    ok = false;
                    break;
                }
                let Some((body, falls)) = region(
                    control, edges, index, loops, bodies, start, limit, active, None,
                ) else {
                    ok = false;
                    break;
                };
                if falls && limit != last_target {
                    ok = false;
                    break;
                }
                cases.push(crate::emit::flow::Case {
                    entry: start,
                    body,
                    falls,
                });
            }
            if ok {
                cases.push(crate::emit::flow::Case {
                    entry: last_target,
                    body: Vec::new(),
                    falls: true,
                });
                return Some((
                    Node::Router {
                        start: at,
                        router_end,
                        blocks,
                        targets,
                        cases,
                        local_merge: false,
                        compact: true,
                    },
                    last_target,
                ));
            }
        }
        // Case B: all targets are disjoint arms meeting at a common `join`.
        if let Some(join) = super::indirect::find_standalone_join(edges, &targets, end)
            && !index.incoming.query(router_end..join).outside(at..join)
        {
            let owner = Loop {
                header: at,
                latch: join - 1,
                continues: false,
                tails: None,
                epilogue: None,
                outer_break: None,
                scope: true,
            };
            let mut cases = Vec::with_capacity(targets.len());
            let mut ok = true;
            for (ord, &start) in targets.iter().enumerate() {
                let limit = targets.get(ord + 1).copied().unwrap_or(join);
                if edges.iter().any(|(&from, next)| {
                    next.iter().any(|&to| {
                        ((start..limit).contains(&to)
                            && !(start..limit).contains(&from)
                            && !((at..router_end).contains(&from) && to == start))
                            || ((start..limit).contains(&from)
                                && !(start..limit).contains(&to)
                                && to != join)
                    })
                }) {
                    ok = false;
                    break;
                }
                let Some((body, falls)) = region(
                    control,
                    edges,
                    index,
                    loops,
                    bodies,
                    start,
                    limit,
                    Some(owner),
                    None,
                ) else {
                    ok = false;
                    break;
                };
                if falls && limit != join {
                    ok = false;
                    break;
                }
                cases.push(crate::emit::flow::Case {
                    entry: start,
                    body,
                    falls,
                });
            }
            if ok {
                let mut probe = [Node::Router {
                    start: at,
                    router_end,
                    blocks,
                    targets,
                    cases,
                    local_merge: false,
                    compact: false,
                }];
                let compact = super::super::tail_merge::compact(&mut probe);
                let [
                    Node::Router {
                        start,
                        router_end,
                        blocks,
                        targets,
                        cases,
                        ..
                    },
                ] = probe
                else {
                    unreachable!();
                };
                return Some((
                    Node::Router {
                        start,
                        router_end,
                        blocks,
                        targets,
                        cases,
                        local_merge: true,
                        compact,
                    },
                    join,
                ));
            }
        }
    }
    None
}

fn can_single_pass_scope(control: &Control<'_>, index: &Edges, start: usize, end: usize) -> bool {
    if start >= end
        || index.incoming.query(start + 1..end).outside(start..end)
        || index.outgoing.query(start..end).outside(start..end + 1)
        || !super::exit::tokens_balanced_inside(control.words, start, end)
    {
        return false;
    }
    (start..end).all(|at| {
        let word = control.words[at];
        let inst = &control.instructions[at];
        !super::super::reconvergence::barrier(inst, word)
            && !super::super::reconvergence::collective(inst)
            && !matches!(
                inst,
                Inst::Exit { .. } | Inst::Kill { .. } | Inst::Indirect { .. }
            )
    })
}

fn register(operand: Operand) -> bool {
    matches!(operand.val, Val::Reg(_) | Val::Ur(_) | Val::Imm(_))
}

fn prove_scope_tail(
    control: &Control<'_>,
    edges: &BTreeMap<usize, Vec<usize>>,
    start: usize,
    scope_end: usize,
) -> Option<(usize, usize)> {
    let limit = (start + 8).min(scope_end);
    for pc in start..limit {
        if control.calls.contains_key(&pc) || control.islands.contains_key(&pc) {
            return None;
        }
        if let Inst::Branch { target, guard } = control.instructions[pc] {
            if guard.is_always() && target == scope_end {
                return Some((start, pc));
            }
            return None;
        }
        if !scope_tail_scalar(&control.instructions[pc], control.words[pc])
            || !edges
                .get(&pc)
                .is_some_and(|next| next.as_slice() == [pc + 1])
        {
            return None;
        }
        if pc + 1 == scope_end {
            return Some((start, scope_end));
        }
    }
    None
}

fn scope_tail_scalar(instruction: &Inst, word: crate::instruction::Word) -> bool {
    scalar(instruction, word)
        || matches!(
            *instruction,
            Inst::Native { word, .. } if matches!(
                word.opcode(),
                0x210 | 0x810 // register/immediate IADD3
                | 0x212 | 0x812 // register/immediate LOP3
                | 0x209 | 0x809 // register/immediate FMNMX
                | 0x81c // PLOP3
            )
        )
}

fn scalar(instruction: &Inst, word: crate::instruction::Word) -> bool {
    match *instruction {
        Inst::Alu {
            dest: Dest::Reg(_),
            op,
            a,
            b,
            c,
            ..
        } => !matches!(op, Alu::Redux) && [a, b, c].into_iter().all(register),
        Inst::SetPred {
            uniform: false,
            a,
            b,
            ..
        }
        | Inst::Sel {
            dest: Dest::Reg(_),
            a,
            b,
            ..
        } => register(a) && register(b),
        Inst::Nop => word.opcode() == 0x918,
        // No memory or constant reads, uniform-register writes, tokens,
        // branches, derivatives, collectives or unknown native operations.
        _ => false,
    }
}
