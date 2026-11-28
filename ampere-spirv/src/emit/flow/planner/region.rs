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
                let next = interval.epilogue.map_or_else(
                    || interval.tails.map_or(interval.end(), |tails| tails.join),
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
                    scope: true,
                };
                let (mut body, falls) = plan_range(control, bodies, at + 1, exit.end(), Some(exit))
                    .or_else(|| {
                        let blocks = super::super::acyclic::prove(
                            control.words,
                            instructions,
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
                    merge_here: false,
                });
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

fn register(operand: Operand) -> bool {
    matches!(operand.val, Val::Reg(_) | Val::Ur(_) | Val::Imm(_))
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
