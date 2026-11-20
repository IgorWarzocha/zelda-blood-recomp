//! Keep proven warp rendezvous inside a structured region, even when the
//! surrounding shader needs block dispatch. A per-lane PC switch is not a
//! rendezvous: a lane may reach the following shuffle before its source lane.
use super::Inst;
use crate::{blocks::ConstantTargets, instruction::Word};
use std::collections::BTreeMap;

pub(in crate::emit) struct Island {
    pub(in crate::emit) end: usize,
    pub(in crate::emit) split: usize,
}

fn collective(inst: &Inst) -> bool {
    matches!(inst, Inst::Native { word, .. } if matches!(word.opcode(), 0x589 | 0x989 | 0xf89 | 0x806 | 0x886 | 0x3a1 | 0x3c2 | 0x3c4))
}

pub(in crate::emit) fn prove(
    words: &[Word],
    instructions: &[Inst],
    constant_targets: Option<&ConstantTargets>,
) -> BTreeMap<usize, Island> {
    let mut incoming = BTreeMap::<usize, Vec<usize>>::new();
    for (from, inst) in instructions.iter().enumerate() {
        if let Inst::Branch { target, .. } = *inst {
            incoming.entry(target).or_default().push(from);
        }
    }
    let mut islands = BTreeMap::new();
    let mut previous_end = 0;
    for (start, &open) in words.iter().enumerate() {
        if start < previous_end
            || open.opcode() != 0x945
            || open.predicate() != 7
            || open.word(2) & !0x3_ffff != 0x0380_0000
        {
            continue;
        }
        let Ok(end) = crate::decode::target_index(start, open, 0x945, words.len()) else {
            continue;
        };
        if end <= start + 2 {
            continue;
        }
        let sync = words[end - 1];
        if sync.opcode() != 0x941
            || sync.predicate() != 7
            || sync.bits(16, 8) != open.bits(16, 8)
            || sync.word(1) != 0
            || sync.word(2) != 0x0380_0000
        {
            continue;
        }
        // Qualify only a closed forward region and a straight continuation
        // into a collective. No participant may exit, drop its token or
        // enter after the rendezvous was established.
        let body = start..end;
        let mut split = None;
        let mut valid = true;
        for at in start + 1..end - 1 {
            match instructions[at] {
                Inst::Branch { target, guard }
                    if words[at].opcode() == 0x947 && at < target && target < end =>
                {
                    if split.is_none() {
                        if guard.is_always() || target != end - 1 {
                            valid = false;
                            break;
                        }
                        split = Some(at);
                    }
                }
                Inst::Branch { .. }
                | Inst::Indirect { .. }
                | Inst::Exit { .. }
                | Inst::Kill { .. } => {
                    valid = false;
                    break;
                }
                inst if matches!(words[at].opcode(), 0x941 | 0x942 | 0x945 | 0x948 | 0xb1d)
                    || (split.is_some() && collective(&inst)) =>
                {
                    valid = false;
                    break;
                }
                _ => {}
            }
        }
        let converged_consumer = instructions[end..]
            .iter()
            .take_while(|inst| {
                !matches!(
                    inst,
                    Inst::Branch { .. }
                        | Inst::Indirect { .. }
                        | Inst::Exit { .. }
                        | Inst::Kill { .. }
                )
            })
            .any(collective);
        let Some(split) = split else { continue };
        if !valid
            || !converged_consumer
            || incoming
                .range(start + 1..end)
                .any(|(_, sources)| sources.iter().any(|at| !body.contains(at)))
            || constant_targets.is_some_and(|targets| {
                targets
                    .entries()
                    .iter()
                    .any(|at| (start + 1..end).contains(at))
            })
        {
            continue;
        }
        islands.insert(start, Island { end, split });
        previous_end = end;
    }
    islands
}
