//! Forward exits belong to their explicit single-entry reconvergence token.
use super::{
    Inst, Island, IslandBody,
    reconvergence::{barrier, token},
};
use crate::{blocks::edges::Edges, instruction::Word};
use std::collections::BTreeMap;

pub(in crate::emit) fn prove(
    words: &[Word],
    instructions: &[Inst],
    islands: &BTreeMap<usize, Island>,
) -> BTreeMap<usize, Island> {
    let mut result = BTreeMap::new();
    if words.len() != instructions.len()
        || instructions
            .iter()
            .any(|inst| matches!(inst, Inst::Indirect { .. }))
    {
        return result;
    }
    let branches: BTreeMap<_, _> = instructions
        .iter()
        .enumerate()
        .filter_map(|(at, inst)| {
            if let Inst::Branch { target, .. } = inst {
                Some((at, *target))
            } else {
                None
            }
        })
        .collect();
    let edges = Edges::new(branches.iter().map(|(&from, &to)| (from, to)));
    let mut tokens = Vec::new();
    for start in 0..words.len() {
        if words[start].opcode() == 0x945 {
            let Some(scope) = token(words, start) else {
                return result;
            };
            tokens.push((start, scope));
        }
    }
    for &(start, scope) in &tokens {
        let end = scope.sync + 1;
        // An enclosing token must stay live through this scope and use a
        // distinct slot. Crossing or overwritten token ownership is unknown.
        let bad_parent = tokens.iter().any(|&(other, parent)| {
            other < start
                && parent.sync >= start
                && (parent.sync <= scope.sync || parent.slot == scope.slot)
        });
        if bad_parent
            || edges.incoming.query(start + 1..end).outside(start..end)
            || islands
                .iter()
                .any(|(&at, island)| start < island.end && at < end)
            || (start + 1..scope.sync).any(|at| {
                let word = words[at];
                let inst = &instructions[at];
                barrier(inst, word)
                    || matches!(word.opcode(), 0x941 | 0x942 | 0x945)
                    || match *inst {
                        Inst::Branch { target, .. } => {
                            word.opcode() != 0x947
                                || word.bits(32, 2) > 1
                                || target <= at
                                || target > scope.sync
                        }
                        Inst::Indirect { .. } | Inst::Exit { .. } | Inst::Kill { .. } => true,
                        _ => false,
                    }
            })
        {
            continue;
        }
        // Ordinary nested skips need no new scope. Recover only a crossing
        // forward edge whose early exit is owned by this exact token join.
        let crossing = branches.range(start + 1..scope.sync).any(|(&at, &target)| {
            target < scope.sync
                && branches
                    .range(at + 1..target)
                    .any(|(_, &exit)| exit == scope.sync)
        });
        if crossing {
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
