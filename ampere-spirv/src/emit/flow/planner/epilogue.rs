//! Keep a single-entry loop-exit epilogue on its original edge.
use super::super::{reconvergence::token, tokens};
use super::*;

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
