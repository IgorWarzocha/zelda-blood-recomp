//! Exact token ownership for structured scopes and their original joins.
use super::reconvergence::{Token, token};
use crate::{blocks::edges::Edges, instruction::Word};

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
