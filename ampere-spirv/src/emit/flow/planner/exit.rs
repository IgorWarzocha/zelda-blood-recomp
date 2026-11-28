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
        instructions: &[Inst],
        edges: &BTreeMap<usize, Vec<usize>>,
        index: &Edges,
        calls: &BTreeMap<usize, Call>,
        interval: Loop,
        alternate: usize,
        end: usize,
    ) -> Option<Self> {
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
        // Crossing an enclosing loop's continue or exiting into either
        // tail from a different region cannot be expressed by this selection.
        if index
            .incoming
            .query(primary..join)
            .outside(interval.header..join)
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
            || calls.range(interval.header..join).next().is_some()
            || !instructions[interval.header..join]
                .iter()
                .all(participation::scalar_tail)
            || (primary..jump).chain(alternate..join).any(|at| {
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
        Some(Self { alternate, join })
    }
}
