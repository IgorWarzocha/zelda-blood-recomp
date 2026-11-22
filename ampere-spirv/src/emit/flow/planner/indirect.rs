//! One source-table switch, whose disjoint cases exit their exact token owner.
use super::*;
use crate::emit::flow::Case;

pub(super) fn cases(
    control: &Control<'_>,
    edges: &BTreeMap<usize, Vec<usize>>,
    index: &Edges,
    loops: &BTreeMap<usize, Loop>,
    bodies: &mut Bodies,
    at: usize,
    end: usize,
    active: Option<Loop>,
) -> Option<Vec<Case>> {
    let owner = active.filter(|owner| owner.scope && owner.end() == end)?;
    let targets = control.targets?.at(at)?;
    if targets.is_empty() || targets.iter().any(|&target| target <= at || target >= end) {
        return None;
    }
    let mut cases = Vec::with_capacity(targets.len());
    for (ordinal, &start) in targets.iter().enumerate() {
        let limit = targets.get(ordinal + 1).copied().unwrap_or(end);
        // Only this switch may enter a case from outside it. No legal guest
        // entry, shared case tail or fallthrough into another case disappears.
        if edges.iter().any(|(&from, next)| {
            next.iter().any(|&to| {
                ((start..limit).contains(&to)
                    && !(start..limit).contains(&from)
                    && !(from == at && to == start))
                    || ((start..limit).contains(&from)
                        && !(start..limit).contains(&to)
                        && to != end)
            })
        }) {
            return None;
        }
        let (body, falls) = region(
            control,
            edges,
            index,
            loops,
            bodies,
            start,
            limit,
            Some(owner),
            None,
        )?;
        if falls && limit != end {
            return None;
        }
        cases.push(Case {
            entry: start,
            body,
            falls,
        });
    }
    Some(cases)
}

pub(in crate::emit) fn qualified(
    words: &[crate::instruction::Word],
    instructions: &[Inst],
    islands: &BTreeMap<usize, Island>,
    targets: &crate::blocks::QualifiedTargets,
) -> Option<(Vec<Node>, bool)> {
    let control = Control {
        words,
        instructions,
        calls: &BTreeMap::new(),
        islands,
        shared_tails: false,
        targets: Some(targets),
    };
    plan_range(&control, &mut Bodies::new(), 0, instructions.len(), None)
}
