//! Two disjoint scalar exit tails that end at the same forward join.
use super::*;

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
                .all(super::participation::scalar_tail)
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
