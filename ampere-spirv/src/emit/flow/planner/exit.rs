//! Loop exits keep proved tails on their original edges.
use super::super::{reconvergence::token, tokens};
use super::*;

// Keep a single-entry loop-exit epilogue on its original edge.
impl Epilogue {
    pub(super) fn prove(
        control: &Control<'_>,
        edges: &BTreeMap<usize, Vec<usize>>,
        index: &Edges,
        interval: Loop,
        join: usize,
        end: usize,
    ) -> Option<Self> {
        let start = interval.end();
        // The original unconditional latch stays the one backedge. The
        // epilogue has one explicit predecessor, so no operation is copied.
        if interval.continues
            || join <= start
            || join >= end
            || !matches!(control.instructions[interval.latch],
                Inst::Branch { guard, .. } if guard.is_always())
            || control.calls.range(interval.header..join).next().is_some()
        {
            return None;
        }
        let incoming = index.incoming.query(start..start + 1);
        let entered = incoming.minimum()?;
        if incoming.maximum() != Some(entered)
            || !(interval.header..start).contains(&entered)
            || index.incoming.query(start + 1..join).outside(start..join)
            || !edges.range(interval.header..start).all(|(_, next)| {
                next.iter().all(|&target| {
                    (interval.header..start).contains(&target) || target == start || target == join
                })
            })
            || (start..join).any(|at| {
                !participation::independent_iteration(&control.instructions[at], control.words[at])
                    || !edges
                        .get(&at)
                        .is_some_and(|next| next.as_slice() == [at + 1])
                    || matches!(control.instructions[at], Inst::Branch { .. })
            })
        {
            return None;
        }
        // Both real exits rendezvous at this original BSYNC. Unlike selecting
        // a tail after an earlier merge, this leaves the loop body's shared
        // accesses and its iteration participation unchanged.
        let owner = (0..interval.header).rev().find_map(|at| {
            let scope = token(control.words, at)?;
            (scope.sync == join).then_some((at, scope))
        })?;
        if !tokens::closed(control.words, index, owner.0, owner.1) {
            return None;
        }
        Some(Self { start, end: join })
    }
}

// Two disjoint scalar exit tails that end at the same forward join.
impl ExitTails {
    pub(super) fn prove(
        control: &Control<'_>,
        edges: &BTreeMap<usize, Vec<usize>>,
        index: &Edges,
        interval: Loop,
        alternate: usize,
        end: usize,
    ) -> Option<Self> {
        let instructions = control.instructions;
        let primary = interval.end();
        let jump = alternate - 1;
        let Inst::Branch {
            target: join,
            guard,
        } = instructions[jump]
        else {
            return None;
        };
        if !guard.is_always() || join <= alternate || join > end {
            return None;
        }
        // The alternate tail either falls directly into `join` or terminates
        // early with an unconditional branch to the same `join` (e.g. inside
        // the left arm of an outer diamond whose right arm starts after it).
        let mut alt_end = alternate;
        while alt_end < join {
            if let Inst::Branch {
                target,
                guard: alt_guard,
            } = instructions[alt_end]
            {
                if alt_guard.is_always() && target == join {
                    break;
                }
                return None;
            }
            if !edges
                .get(&alt_end)
                .is_some_and(|next| next.as_slice() == [alt_end + 1])
            {
                return None;
            }
            alt_end += 1;
        }
        let check_end = if alt_end < join { alt_end + 1 } else { join };
        // Crossing an enclosing loop's continue or exiting into either
        // tail from a different region cannot be expressed by this selection.
        if index
            .incoming
            .query(primary..check_end)
            .outside(interval.header..check_end)
        {
            return None;
        }
        let mut primary_entered = false;
        for (_, targets) in edges.range(interval.header..primary) {
            for &target in targets {
                match target {
                    t if (interval.header..primary).contains(&t) || t == alternate => {}
                    t if t == primary => primary_entered = true,
                    _ => return None,
                }
            }
        }
        if !primary_entered
            || control
                .calls
                .range(interval.header..check_end)
                .next()
                .is_some()
            || control
                .islands
                .range(interval.header..check_end)
                .next()
                .is_some()
            || !loop_body_independent(control, interval.header, check_end, None)
            || (primary..jump).any(|at| {
                !edges
                    .get(&at)
                    .is_some_and(|next| next.as_slice() == [at + 1])
                    || matches!(instructions[at], Inst::Branch { .. })
            })
            || !edges
                .get(&jump)
                .is_some_and(|next| next.as_slice() == [join])
        {
            return None;
        }
        Some(Self { alternate, alt_end })
    }
}

impl OuterBreak {
    pub(super) fn prove(
        control: &Control<'_>,
        edges: &BTreeMap<usize, Vec<usize>>,
        index: &Edges,
        interval: Loop,
        exit: usize,
        end: usize,
        enclosing_outer: Option<Loop>,
        active: Option<Loop>,
    ) -> Option<Self> {
        let primary = interval.end();
        let outer_bounds = enclosing_outer.map(|o| (o.header, o.end()));
        if exit <= primary
            || exit > end
            || control
                .calls
                .range(interval.header..primary)
                .next()
                .is_some()
            || control
                .islands
                .range(interval.header..primary)
                .next()
                .is_some()
            || !loop_body_independent(control, interval.header, primary, outer_bounds)
        {
            return None;
        }
        let mut primary_entered = false;
        for (_, targets) in edges.range(interval.header..primary) {
            for &target in targets {
                match target {
                    t if (interval.header..primary).contains(&t) || t == exit => {}
                    t if t == primary => primary_entered = true,
                    _ => return None,
                }
            }
        }
        if !primary_entered {
            return None;
        }
        if let Some(outer) = enclosing_outer {
            let outer_alt = outer
                .tails
                .map(|t| t.alternate)
                .or_else(|| outer.outer_break.map(|o| o.target));
            let outer_end = outer.end();
            if Some(exit) == outer_alt {
                return Some(Self {
                    target: exit,
                    primary_end: primary,
                    tail_start: exit,
                    tail_end: exit,
                    enclosing_target: exit,
                    enclosing_alternate: true,
                    next_pc: primary,
                });
            }
            if exit == outer_end {
                return Some(Self {
                    target: exit,
                    primary_end: primary,
                    tail_start: exit,
                    tail_end: exit,
                    enclosing_target: exit,
                    enclosing_alternate: false,
                    next_pc: primary,
                });
            }
            // Inner loop with a short private primary tail jumping to `resume`
            // (inside `outer`) and an alternate tail jumping to `outer`'s exit.
            let jump = exit - 1;
            if let Inst::Branch {
                target: resume,
                guard,
            } = control.instructions[jump]
                && guard.is_always()
                && resume > exit
                && resume <= outer_end
                && control.calls.range(primary..resume).next().is_none()
                && control.islands.range(primary..resume).next().is_none()
                && !index
                    .incoming
                    .query(primary..resume)
                    .outside(interval.header..resume)
                && loop_body_independent(control, primary, resume, outer_bounds)
                && (primary..jump).all(|at| {
                    edges
                        .get(&at)
                        .is_some_and(|next| next.as_slice() == [at + 1])
                        && !matches!(control.instructions[at], Inst::Branch { .. })
                })
                && let tail_jump = resume - 1
                && let Inst::Branch {
                    target: enclosing_target,
                    guard: tail_guard,
                } = control.instructions[tail_jump]
                && tail_guard.is_always()
                && (exit..tail_jump).all(|at| {
                    edges
                        .get(&at)
                        .is_some_and(|next| next.as_slice() == [at + 1])
                        && !matches!(control.instructions[at], Inst::Branch { .. })
                })
            {
                let enclosing_alternate = if Some(enclosing_target) == outer_alt {
                    Some(true)
                } else if enclosing_target == outer_end {
                    Some(false)
                } else {
                    None
                };
                if let Some(enclosing_alternate) = enclosing_alternate {
                    return Some(Self {
                        target: exit,
                        primary_end: jump,
                        tail_start: exit,
                        tail_end: tail_jump,
                        enclosing_target,
                        enclosing_alternate,
                        next_pc: resume,
                    });
                }
            }
            // Loop nested inside a larger outer loop, breaking to an
            // intermediate SinglePass scope inside `outer` (verified by
            // `active.end() == exit` in `region()`).
            if exit < outer_end && tokens_balanced_inside(control.words, interval.header, primary) {
                return Some(Self {
                    target: exit,
                    primary_end: primary,
                    tail_start: exit,
                    tail_end: exit,
                    enclosing_target: exit,
                    enclosing_alternate: false,
                    next_pc: primary,
                });
            }
            return None;
        }
        // Top-level loop breaking to an enclosing scope (either already active
        // or recovered by an enclosing SinglePass scope during region emission).
        if active.is_none() || active.is_some_and(|scope| scope.end() == exit) {
            return Some(Self {
                target: exit,
                primary_end: primary,
                tail_start: exit,
                tail_end: exit,
                enclosing_target: exit,
                enclosing_alternate: false,
                next_pc: primary,
            });
        }
        None
    }
}

pub(super) fn tokens_balanced_inside(
    words: &[crate::instruction::Word],
    start: usize,
    end: usize,
) -> bool {
    tokens_balanced_within(words, start, end, None)
}

fn tokens_balanced_within(
    words: &[crate::instruction::Word],
    start: usize,
    end: usize,
    outer_bounds: Option<(usize, usize)>,
) -> bool {
    let mut active = Vec::new();
    let mut outer_slots = Vec::new();
    if let Some((outer_start, outer_end)) = outer_bounds {
        for at in outer_start..start {
            if words[at].opcode() == 0x945
                && let Some(scope) = token(words, at)
                && scope.sync >= start
                && scope.sync < outer_end
            {
                outer_slots.push(scope);
            }
        }
    }
    for at in start..end {
        let word = words[at];
        match word.opcode() {
            0x945 => {
                let Some(scope) = token(words, at) else {
                    return false;
                };
                if scope.sync >= end
                    || active
                        .last()
                        .is_some_and(|outer: &super::super::reconvergence::Token| {
                            scope.sync >= outer.sync
                        })
                    || active.iter().any(|outer| outer.slot == scope.slot)
                {
                    return false;
                }
                active.push(scope);
            }
            0x941 => {
                if active.last().is_some_and(|scope| scope.sync == at) {
                    active.pop();
                } else if outer_slots.iter().any(|scope| scope.sync == at) {
                    // Closing a token opened in the enclosing outer loop.
                } else {
                    return false;
                }
            }
            0x942 => {
                if word.word(1) != 0
                    || word.word(2) != 0x0380_0000
                    || !(active.iter().any(|scope| scope.slot == word.bits(16, 8))
                        || outer_slots
                            .iter()
                            .any(|scope| scope.slot == word.bits(16, 8)))
                {
                    return false;
                }
            }
            _ => {}
        }
    }
    active.is_empty()
}

fn loop_body_independent(
    control: &Control<'_>,
    start: usize,
    end: usize,
    outer_bounds: Option<(usize, usize)>,
) -> bool {
    if !tokens_balanced_within(control.words, start, end, outer_bounds) {
        return false;
    }
    (start..end).all(|at| {
        let word = control.words[at];
        let inst = &control.instructions[at];
        if super::super::reconvergence::barrier(inst, word)
            || super::super::reconvergence::collective(inst)
            || super::super::reconvergence::observes_lane_order(inst, word)
        {
            return false;
        }
        let token = matches!(inst, Inst::Nop) && matches!(word.opcode(), 0x941 | 0x942 | 0x945);
        token || participation::scalar_tail(inst) || super::super::closed::independent(inst, word)
    })
}
