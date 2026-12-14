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
    uniform: bool,
) -> Option<(Vec<Case>, usize, bool)> {
    let targets = control.targets?.at(at)?;
    if targets.is_empty() || targets.iter().any(|&target| target <= at || target >= end) {
        return None;
    }
    let (join, owner, standalone, case_end) = if let Some(owner) = active.filter(|owner| {
        owner.scope
            && (owner.end() == end
                || matches!(
                    control.instructions.get(end),
                    Some(Inst::Branch { target, guard })
                        if guard.is_always() && *target == owner.end()
                ))
    }) {
        (owner.end(), owner, false, end)
    } else {
        // A uniform BRXU (or a lane-independent BRX) with a single forward
        // join needs no enclosing BSSY/BSYNC token to form a structured switch.
        let join = find_standalone_join(edges, targets, end)?;
        if !uniform
            && (targets[0]..join).any(|pc| {
                let word = control.words[pc];
                let inst = &control.instructions[pc];
                super::super::reconvergence::barrier(inst, word)
                    || super::super::reconvergence::collective(inst)
                    || super::super::reconvergence::observes_lane_order(inst, word)
                    || matches!(word.opcode(), 0x941 | 0x942 | 0x945)
            })
        {
            return None;
        }
        let owner = Loop {
            header: at,
            latch: join - 1,
            continues: false,
            tails: None,
            epilogue: None,
            outer_break: None,
            scope: true,
        };
        (join, owner, true, join)
    };
    let mut cases = Vec::with_capacity(targets.len());
    for (ordinal, &start) in targets.iter().enumerate() {
        let limit = targets.get(ordinal + 1).copied().unwrap_or(case_end);
        // Only this switch may enter a case from outside it. No legal guest
        // entry, shared case tail or fallthrough into another case disappears.
        if edges.iter().any(|(&from, next)| {
            next.iter().any(|&to| {
                ((start..limit).contains(&to)
                    && !(start..limit).contains(&from)
                    && !(from == at && to == start))
                    || ((start..limit).contains(&from)
                        && !(start..limit).contains(&to)
                        && to != join
                        && !(limit == case_end && to == case_end))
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
        if falls && limit != case_end {
            return None;
        }
        cases.push(Case {
            entry: start,
            body,
            falls,
        });
    }
    if standalone {
        // Standalone OpSwitch merges directly at `join` (merge_here = true)
        // only when every internal break is a tail exit so SPIR-V structured
        // selection-merge rules remain valid.
        let mut wrapper = [Node::Switch {
            index: at,
            reg: 0,
            uniform,
            cases,
            merge_here: false,
        }];
        if !super::super::tail_merge::compact(&mut wrapper) {
            return None;
        }
        let [Node::Switch { cases, .. }] = wrapper else {
            unreachable!();
        };
        return Some((cases, join, true));
    }
    Some((cases, join, false))
}

pub(super) fn find_standalone_join(
    edges: &BTreeMap<usize, Vec<usize>>,
    targets: &[usize],
    end: usize,
) -> Option<usize> {
    let last_start = *targets.last()?;
    let mut join: Option<usize> = None;
    for window in targets.windows(2) {
        let [start, limit] = [window[0], window[1]];
        for (&from, next) in edges.range(start..limit) {
            for &to in next {
                if !(start..limit).contains(&to) {
                    if to <= last_start || to > end {
                        return None;
                    }
                    if let Some(prev) = join {
                        if prev != to {
                            return None;
                        }
                    } else {
                        join = Some(to);
                    }
                }
            }
            let _ = from;
        }
    }
    let join = join?;
    if join <= last_start || join > end {
        return None;
    }
    Some(join)
}

pub(in crate::emit) fn qualified(
    words: &[crate::instruction::Word],
    instructions: &[Inst],
    calls: Option<&BTreeMap<usize, Call>>,
    islands: &BTreeMap<usize, Island>,
    targets: &crate::blocks::QualifiedTargets,
    shared_tails: bool,
) -> Option<(Vec<Node>, bool)> {
    let empty = BTreeMap::new();
    let control = Control {
        words,
        instructions,
        calls: calls.unwrap_or(&empty),
        islands,
        shared_tails,
        targets: Some(targets),
    };
    plan_range(&control, &mut Bodies::new(), 0, instructions.len(), None)
}
