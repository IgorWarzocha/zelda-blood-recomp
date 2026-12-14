//! Forward exits belong to their exact, properly nested reconvergence tokens.
use super::{
    Inst, Island, IslandBody, Procedures,
    reconvergence::{barrier, token},
    tokens,
};
use crate::{blocks::edges::Edges, instruction::Word};
use std::collections::BTreeMap;

pub(in crate::emit) fn prove(
    words: &[Word],
    instructions: &[Inst],
    islands: &BTreeMap<usize, Island>,
    procedures: &Procedures<'_>,
) -> BTreeMap<usize, Island> {
    let mut result = BTreeMap::new();
    if words.len() != instructions.len() {
        return result;
    }
    let branches: BTreeMap<_, _> = instructions
        .iter()
        .enumerate()
        .filter_map(|(at, inst)| {
            if let Inst::Branch { target, .. } = inst
                && !procedures.call(at)
            {
                Some((at, *target))
            } else {
                None
            }
        })
        .collect();
    let edges = Edges::new(branches.iter().map(|(&from, &to)| (from, to)));
    let mut scopes = Vec::new();
    for start in 0..words.len() {
        if words[start].opcode() == 0x945 {
            let Some(scope) = token(words, start) else {
                return result;
            };
            scopes.push((start, scope));
        }
    }
    let mut admitted = Vec::new();
    for &(start, scope) in &scopes {
        let end = scope.sync + 1;
        let Some(broken_inners) =
            tokens::closed_with_breaks(words, instructions, &edges, start, scope)
        else {
            continue;
        };
        if islands.iter().any(|(&at, island)| {
            start < island.end && at < end && !(start < at && island.end < end)
        }) || (start + 1..scope.sync).any(|at| {
            let word = words[at];
            let inst = &instructions[at];
            barrier(inst, word)
                || match *inst {
                    Inst::Branch { .. } if procedures.call(at) => false,
                    Inst::Branch { target, .. } => {
                        word.opcode() != 0x947
                            || word.bits(32, 2) > 1
                            || target <= start
                            || target > scope.sync
                    }
                    Inst::Indirect { .. } | Inst::Kill { .. } => true,
                    _ => false,
                }
        }) {
            continue;
        }
        let crossing = !broken_inners.is_empty()
            || branches.range(start + 1..scope.sync).any(|(&at, &target)| {
                target > at + 1
                    && target < scope.sync
                    && branches
                        .range(at + 1..target)
                        .any(|(_, &exit)| exit == scope.sync)
            });
        admitted.push((start, end, crossing, broken_inners));
    }
    // Retain each nested token as its own scope when its enclosing recovery
    // needs one — EXCEPT inner tokens that break directly to an outer scope's
    // join, which must stay plain selection merges so SPIR-V breaks target
    // the enclosing scope's OpLoopMerge.
    for (idx, &(start, end, crossing, _)) in admitted.iter().enumerate() {
        let broken_by_outer =
            admitted
                .iter()
                .enumerate()
                .any(|(other_idx, (outer, stop, _, broken))| {
                    other_idx != idx && *outer < start && end < *stop && broken.contains(&start)
                });
        if broken_by_outer {
            continue;
        }
        if crossing
            || admitted
                .iter()
                .any(|&(outer, stop, recover, _)| recover && outer < start && end < stop)
        {
            result.insert(
                start,
                Island {
                    end,
                    body: IslandBody::Forward,
                },
            );
        }
    }
    result
}
