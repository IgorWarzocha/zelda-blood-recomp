//! Recover a private forward token island even when its caller needs dispatch.
use super::{
    Island, IslandBody, Procedures, acyclic, closed,
    reconvergence::{Token, barrier, collective, observes_lane_order, token},
};
use crate::{blocks::edges::Edges, decode::Inst, instruction::Word};
use std::collections::BTreeMap;

pub(in crate::emit) fn prove(
    words: &[Word],
    instructions: &[Inst],
    procedures: &Procedures<'_>,
    islands: &BTreeMap<usize, Island>,
) -> BTreeMap<usize, Island> {
    let mut recovered = BTreeMap::new();
    if !words.iter().any(|word| word.opcode() == 0x942) {
        return recovered;
    }
    let scopes: BTreeMap<_, _> = words
        .iter()
        .enumerate()
        .filter(|(_, word)| word.opcode() == 0x945)
        .filter_map(|(at, _)| Some((at, token(words, at)?)))
        .collect();
    // An undecoded token has unknown ownership, even if its open is outside
    // the interval we want to replace.
    if scopes.len() != words.iter().filter(|word| word.opcode() == 0x945).count() {
        return recovered;
    }
    let edges = Edges::new(
        instructions
            .iter()
            .enumerate()
            .filter_map(|(at, inst)| match *inst {
                Inst::Branch { target, .. } => Some((at, target)),
                _ => None,
            }),
    );
    let mut last_end = 0;
    for (&start, &scope) in &scopes {
        let end = scope.sync + 1;
        let replaces_closed = islands
            .get(&start)
            .is_some_and(|island| island.end == end && matches!(island.body, IslandBody::Closed));
        if start < last_end
            || islands.iter().any(|(&at, island)| {
                at < end
                    && island.end > start
                    // A coincident closed dispatcher already shadows its
                    // children. Retain them as before if a barrier revokes
                    // this interval. Do not absorb other independent islands.
                    && !(replaces_closed && at >= start && island.end <= end)
            })
            || procedures
                .entries()
                .any(|entry| (start + 1..end).contains(&entry))
            || scopes.range(..start).any(|(_, parent)| {
                parent.sync >= start && (parent.sync <= scope.sync || parent.slot == scope.slot)
            })
            || !body(words, instructions, &scopes, &edges, start, scope)
        {
            continue;
        }
        if let Some(blocks) = acyclic::blocks(instructions, None, start + 1, scope.sync) {
            recovered.insert(
                start,
                Island {
                    end,
                    body: IslandBody::BreakJoin(blocks),
                },
            );
            last_end = end;
        }
    }
    recovered
}

fn body(
    words: &[Word],
    instructions: &[Inst],
    scopes: &BTreeMap<usize, Token>,
    edges: &Edges,
    start: usize,
    outer: Token,
) -> bool {
    if edges
        .incoming
        .query(start + 1..outer.sync + 1)
        .outside(start..outer.sync + 1)
    {
        return false;
    }
    let mut active = vec![outer];
    let mut paired = None;
    let mut abandoned = false;
    for at in start + 1..outer.sync {
        let word = words[at];
        let inst = &instructions[at];
        let owner = *active.last().unwrap();
        match word.opcode() {
            0x945 => {
                let inner = scopes[&at];
                if inner.sync >= owner.sync
                    || active.iter().any(|scope| scope.slot == inner.slot)
                    || scopes
                        .range(..start)
                        .any(|(_, scope)| scope.sync >= outer.sync && scope.slot == inner.slot)
                    || edges
                        .incoming
                        .query(at + 1..inner.sync + 1)
                        .outside(at..inner.sync + 1)
                {
                    return false;
                }
                active.push(inner);
            }
            0x941 if active.len() > 1 && owner.sync == at => {
                active.pop();
            }
            0x942 if active.len() > 1 && word.bits(16, 8) == owner.slot && paired.is_none() => {
                let parent = active[active.len() - 2];
                paired = break_branch(words, instructions, edges, at, owner.sync, parent.sync);
                if paired.is_none() {
                    return false;
                }
            }
            0x941 | 0x942 => return false,
            _ => {
                if let Inst::Branch { target, .. } = *inst {
                    if word.opcode() != 0x947
                        || word.bits(32, 2) > 1
                        || target <= at
                        || (target > owner.sync && paired != Some(at))
                    {
                        return false;
                    }
                    if paired == Some(at) {
                        abandoned = true;
                        paired = None;
                    }
                } else if !independent(inst, word) {
                    return false;
                }
            }
        }
    }
    abandoned && active.len() == 1 && paired.is_none()
}

fn independent(inst: &Inst, word: Word) -> bool {
    if barrier(inst, word)
        || collective(inst)
        || observes_lane_order(inst, word)
        || matches!(inst, Inst::Mem { .. })
        || matches!(word.opcode(), 0x381 | 0x981)
    {
        return false;
    }
    closed::independent(inst, word)
        || matches!(inst, Inst::ZeroRegs { .. } | Inst::Gather { .. })
        || matches!(inst, Inst::Native { .. } if matches!(
            word.opcode(),
            0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x419
            // Compute TLD/TLD4 read the reached descriptor at this PC. They
            // do not write memory, recruit helpers or use lane exchanges.
            | 0xb63 | 0xf63 | 0xb66 | 0xf66 | 0x367
        ))
}

fn break_branch(
    words: &[Word],
    instructions: &[Inst],
    edges: &Edges,
    at: usize,
    inner_sync: usize,
    outer_sync: usize,
) -> Option<usize> {
    let breaking = words[at];
    let pred = breaking.predicate();
    if pred & 7 == 7
        || breaking.bits(24, 8) != 0
        || breaking.word(1) != 0
        || breaking.word(2) != 0x0380_0000
    {
        return None;
    }
    for next in at + 1..inner_sync {
        let word = words[next];
        if edges.incoming.query(next..next + 1).any() {
            // Otherwise the branch could be entered without this BREAK.
            return None;
        }
        match instructions[next] {
            Inst::Branch { target, guard }
                if word.opcode() == 0x947
                    && word.bits(32, 2) == 0
                    && target == outer_sync
                    && guard.condition.is_always()
                    && word.predicate() == pred =>
            {
                return Some(next);
            }
            _ => {
                let slot = pred & 7;
                let preserves = match word.opcode() {
                    // Both PLOP3 outputs must preserve the controlling lane
                    // predicate. IMAD here has no predicate destination.
                    0x81c => word.bits(81, 3) != slot && word.bits(84, 3) != slot,
                    0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 => word.bits(81, 3) == 7,
                    0x918 => true,
                    _ => false,
                };
                if !preserves {
                    return None;
                }
            }
        }
    }
    None
}
