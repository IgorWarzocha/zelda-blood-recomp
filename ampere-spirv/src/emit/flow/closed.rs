//! Confine an unstructured direct cycle to its exact single-entry/exit interval.
//! The interval keeps its original PC cases; the surrounding program may then
//! use ordinary structured control flow instead of sharing one large switch.
use super::{Alu, Inst, Island, IslandBody, Procedures};
use crate::{blocks::edges::Edges, instruction::Word};
use std::{collections::BTreeMap, ops::Range};

pub(in crate::emit) fn prove(
    words: &[Word],
    instructions: &[Inst],
    procedures: &Procedures<'_>,
) -> BTreeMap<usize, Island> {
    let mut result = BTreeMap::new();
    if instructions.is_empty() || words.len() != instructions.len() {
        return result;
    }
    let edges = Edges::new(
        instructions
            .iter()
            .enumerate()
            .flat_map(|(at, instruction)| {
                procedures
                    .successors(instruction, at)
                    .into_iter()
                    .flatten()
                    .map(move |next| (at, next))
            }),
    );
    let mut reachable = vec![false; instructions.len()];
    let mut pending: Vec<_> = procedures.entries().collect();
    while let Some(at) = pending.pop() {
        if at >= instructions.len() || std::mem::replace(&mut reachable[at], true) {
            continue;
        }
        pending.extend(
            procedures
                .successors(&instructions[at], at)
                .into_iter()
                .flatten(),
        );
    }

    // Do not invent a join inside or across an explicit guest token scope,
    // including scopes which the existing reconvergence proof did not admit.
    let mut scopes = Vec::new();
    for (at, &word) in words.iter().enumerate() {
        if word.opcode() == 0x945 {
            let Ok(end) = crate::decode::target_index(at, word, 0x945, words.len()) else {
                return result;
            };
            if end <= at {
                return result;
            }
            scopes.push(at..end);
        }
    }

    let mut candidates = Vec::new();
    for (at, instruction) in instructions.iter().enumerate() {
        let Inst::Branch { target, .. } = *instruction else {
            continue;
        };
        if !reachable[at] || target > at {
            continue;
        }
        let Some(range) = close(&edges, target..at + 1, instructions.len()) else {
            continue;
        };
        if scopes
            .iter()
            .any(|scope| range.start < scope.end && scope.start < range.end)
            || range
                .clone()
                .any(|at| !independent(&instructions[at], words[at]))
        {
            continue;
        }
        candidates.push(range);
    }
    // Nested backedges can prove the same enclosing interval. Keep the outer
    // interval once; partial overlaps are conservatively left to dispatch.
    candidates.sort_unstable_by_key(|range| (range.start, std::cmp::Reverse(range.end)));
    let mut previous_end = 0;
    for range in candidates {
        if range.start < previous_end {
            continue;
        }
        previous_end = range.end;
        result.insert(
            range.start,
            Island {
                end: range.end,
                body: IslandBody::Closed,
            },
        );
    }
    result
}

fn close(edges: &Edges, mut range: Range<usize>, count: usize) -> Option<Range<usize>> {
    loop {
        let before = range.clone();
        // Every legal interior entry must belong to this same interval. An
        // earlier conditional bypass expands it to include the real split.
        let incoming = edges.incoming.query(range.start + 1..range.end);
        if let Some(first) = incoming.minimum() {
            range.start = range.start.min(first);
        }
        if let Some(last) = incoming.maximum() {
            range.end = range.end.max(last + 1);
        }
        let outgoing = edges.outgoing.query(range.clone());
        if let Some(first) = outgoing.minimum() {
            range.start = range.start.min(first);
        }
        if let Some(last) = outgoing.maximum() {
            range.end = range.end.max(last);
        }
        // A real instruction owns the sole successor. Falling out of the
        // source and closed infinite loops keep the original fault/dispatch.
        if range.end >= count {
            return None;
        }
        if range == before {
            return (outgoing.maximum() == Some(range.end)).then_some(range);
        }
    }
}

pub(super) fn independent(instruction: &Inst, word: Word) -> bool {
    match *instruction {
        // A read can fault and must remain at its original dynamic PC. This
        // proof neither speculates it nor treats an unused result as pure.
        // Stores, atomics, shared accesses, fences and participation-sensitive
        // operations cannot move behind this local join.
        Inst::Native { word, .. } => match word.opcode() {
            0x91a => word.word(0) == 0x791a && word.word(2) == 0 && word.word(1) & !0x7fff == 0x8000,
            0x381 | 0x981 => matches!(word.bits(77, 4), 0 | 4 | 5),
            0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 // IADD3
            | 0x211 | 0x811 | 0xa11 | 0xc11 | 0x291 | 0x891 // LEA
            | 0x212 | 0x812 | 0xa12 | 0xc12 | 0x292 | 0x892 // LOP3
            | 0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 // IMAD
            | 0x225 | 0x625 | 0x825 | 0x227 | 0x827 | 0xa27 // IMAD.WIDE / IMAD.X
            | 0x2a4 | 0x4a4 | 0x8a4 | 0x2a5 | 0x8a5 // UIMAD
            | 0x209 | 0x809 | 0xa09 | 0xc09 // FMNMX
            | 0x219 | 0x819 | 0xa19 | 0xc19 | 0x899 | 0x299 | 0x499 // SHF
            | 0x81c | 0x89c // PLOP3
            | 0xb82 | 0xab9 | 0xabb // constant reads
            | 0x387 | 0x983 | 0x987 // per-invocation local memory
            => true,
            _ => false,
        },
        Inst::Nop => {
            word.opcode() == 0x918
                || (word.opcode() == 0x91a
                    && word.word(0) == 0x791a
                    && word.word(2) == 0
                    && word.word(1) & !0x7fff == 0x8000)
        }
        Inst::Branch { .. } => word.opcode() == 0x947,
        Inst::Alu { op, .. } => !matches!(op, Alu::Redux),
        Inst::Mem { store: false, .. }
        | Inst::CBufLoad { .. }
        | Inst::Ldc { .. }
        | Inst::Local { .. }
        | Inst::ZeroRegs { .. }
        | Inst::SetPred { .. }
        | Inst::Sel { .. }
        | Inst::Plop { .. }
        | Inst::Prmt { .. }
        | Inst::P2r { .. }
        | Inst::R2p { .. } => true,
        _ => false,
    }
}
