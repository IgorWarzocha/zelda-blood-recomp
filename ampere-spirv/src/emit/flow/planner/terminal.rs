//! A uniquely entered terminal block remains one original dynamic path.
//! Stores and faultable reads stay at their source PCs on that same path;
//! this proof neither speculates work nor splits a multi-predecessor join.
use super::super::reconvergence::{barrier, collective, token};
use super::*;

pub(super) fn prove(
    control: &Control<'_>,
    edges: &Edges,
    branch: usize,
    start: usize,
) -> Option<usize> {
    let incoming = edges.incoming.query(start..start + 1);
    if incoming.minimum() != Some(branch) || incoming.maximum() != Some(branch) {
        return None;
    }
    // Exiting through a live token may change which lanes rendezvous. This
    // recovery is only for a terminal edge outside all guest token scopes.
    for at in 0..branch {
        if control.words[at].opcode() == 0x945 && token(control.words, at)?.sync >= branch {
            return None;
        }
    }
    for at in start..control.instructions.len() {
        let inst = &control.instructions[at];
        let word = control.words[at];
        if barrier(inst, word)
            || collective(inst)
            || matches!(word.opcode(), 0x941 | 0x942 | 0x945)
            || control.calls.contains_key(&at)
        {
            return None;
        }
        match *inst {
            Inst::Exit { guard, condition } if guard.is_always() && condition.is_always() => {
                if edges
                    .incoming
                    .query(start + 1..at + 1)
                    .outside(start..at + 1)
                {
                    return None;
                }
                return Some(at);
            }
            Inst::Branch { .. } | Inst::Indirect { .. } | Inst::Exit { .. } | Inst::Kill { .. } => {
                return None;
            }
            _ => {}
        }
    }
    None
}
