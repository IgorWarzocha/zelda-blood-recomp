//! Exact token ownership for structured scopes and their original joins.
use super::reconvergence::{Token, barrier, collective, token};
use crate::{blocks::edges::Edges, decode::Inst, instruction::Word};
use std::collections::BTreeSet;

pub(super) fn closed(words: &[Word], edges: &Edges, start: usize, outer: Token) -> bool {
    let end = outer.sync + 1;
    if edges.incoming.query(start + 1..end).outside(start..end) {
        return false;
    }
    // A containing token must remain live and keep a distinct slot.
    for at in 0..start {
        if words[at].opcode() != 0x945 {
            continue;
        }
        let Some(parent) = token(words, at) else {
            return false;
        };
        if parent.sync >= start && (parent.sync <= outer.sync || parent.slot == outer.slot) {
            return false;
        }
    }
    let mut active = vec![outer];
    for at in start + 1..outer.sync {
        match words[at].opcode() {
            0x945 => {
                let Some(inner) = token(words, at) else {
                    return false;
                };
                if inner.sync >= active.last().unwrap().sync
                    || active.iter().any(|scope| scope.slot == inner.slot)
                    || edges
                        .incoming
                        .query(at + 1..inner.sync + 1)
                        .outside(at..inner.sync + 1)
                {
                    return false;
                }
                active.push(inner);
            }
            0x941 => {
                if active.len() == 1 || active.last().is_none_or(|scope| scope.sync != at) {
                    return false;
                }
                active.pop();
            }
            // Explicit token abandonment needs a separate lifetime proof.
            0x942 => return false,
            _ => {}
        }
    }
    active.len() == 1
}

/// Like `closed`, but also allows an inner token to be abandoned by `BREAK @P`
/// immediately paired with predicate-preserving operations and `BRA @P -> outer.sync`.
/// Returns the start PCs of inner tokens that contain such breaks (so the caller
/// keeps them as selection merges instead of wrapping them in nested loop scopes).
pub(super) fn closed_with_breaks(
    words: &[Word],
    instructions: &[Inst],
    edges: &Edges,
    start: usize,
    outer: Token,
) -> Option<BTreeSet<usize>> {
    let end = outer.sync + 1;
    if edges.incoming.query(start + 1..end).outside(start..end) {
        return None;
    }
    for at in 0..start {
        if words[at].opcode() != 0x945 {
            continue;
        }
        let parent = token(words, at)?;
        if parent.sync >= start && (parent.sync <= outer.sync || parent.slot == outer.slot) {
            return None;
        }
    }
    let mut active = vec![(start, outer)];
    let mut broken_inners = BTreeSet::new();
    for at in start + 1..outer.sync {
        match words[at].opcode() {
            0x945 => {
                let inner = token(words, at)?;
                if inner.sync >= active.last().unwrap().1.sync
                    || active.iter().any(|(_, scope)| scope.slot == inner.slot)
                    || edges
                        .incoming
                        .query(at + 1..inner.sync + 1)
                        .outside(at..inner.sync + 1)
                {
                    return None;
                }
                active.push((at, inner));
            }
            0x941 => {
                if active.len() == 1 || active.last().is_none_or(|(_, scope)| scope.sync != at) {
                    return None;
                }
                active.pop();
            }
            0x942 => {
                // Only permit abandoning strictly nested inner tokens inside
                // `outer`, never abandoning `outer` itself. Require the inner
                // token interval to have no barriers, collectives, or shared
                // memory ops, and all branches inside it to stay within `outer`.
                if active.len() <= 1
                    || words[at].word(1) != 0
                    || words[at].word(2) & !0x0780_0000 != 0
                {
                    return None;
                }
                let slot = words[at].bits(16, 8);
                let Some(pos) = active[1..].iter().rposition(|(_, s)| s.slot == slot) else {
                    return None;
                };
                let (inner_start, inner) = active[1 + pos];
                if !inner_break_safe(words, instructions, inner_start, inner.sync, outer.sync) {
                    return None;
                }
                let max_exit = edges
                    .outgoing
                    .query(inner_start + 1..inner.sync)
                    .maximum()
                    .unwrap_or(inner.sync);
                for &(anc_start, anc) in &active[1..] {
                    if anc_start >= inner_start || anc.sync < max_exit {
                        broken_inners.insert(anc_start);
                    }
                }
            }
            _ => {}
        }
    }
    (active.len() == 1).then_some(broken_inners)
}

fn inner_break_safe(
    words: &[Word],
    instructions: &[Inst],
    inner_start: usize,
    inner_sync: usize,
    outer_sync: usize,
) -> bool {
    (inner_start + 1..inner_sync).all(|pc| {
        let word = words[pc];
        let inst = &instructions[pc];
        if barrier(inst, word)
            || collective(inst)
            || matches!(
                word.opcode(),
                0x388 | 0x988 | 0xfae | 0x984 | 0x83b | 0x38c | 0x38d | 0xf8c
            )
        {
            return false;
        }
        match *inst {
            Inst::Branch { target, .. } => {
                word.opcode() == 0x947
                    && word.bits(32, 2) <= 1
                    && target > inner_start
                    && target <= outer_sync
            }
            Inst::Indirect { .. } | Inst::Kill { .. } => false,
            _ => true,
        }
    })
}
