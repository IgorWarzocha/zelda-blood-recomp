//! Keep proven warp rendezvous inside a structured region, even when the
//! surrounding shader needs block dispatch. A per-lane PC switch is not a
//! rendezvous: a lane may reach the following shuffle before its source lane.
use super::{Alu, Inst, Island, IslandBody};
use crate::{blocks::ConstantTargets, instruction::Word};
use std::collections::BTreeMap;

pub(super) fn collective(inst: &Inst) -> bool {
    match inst {
        Inst::Shuffle { .. }
        | Inst::Vote { .. }
        | Inst::Match { .. }
        | Inst::Transpose { .. }
        | Inst::Alu { op: Alu::Redux, .. } => true,
        Inst::Native { word, .. } => matches!(
            word.opcode(),
            0x589 | 0x989 | 0xf89 | 0x806 | 0x886 | 0x3a1 | 0x3c2 | 0x3c4 | 0x23a | 0x23c | 0x83b
        ),
        _ => false,
    }
}

#[derive(Clone, Copy)]
pub(super) struct Token {
    pub(super) slot: u32,
    pub(super) sync: usize,
}

pub(super) fn token(words: &[Word], start: usize) -> Option<Token> {
    let open = words[start];
    if open.opcode() != 0x945 || open.predicate() != 7 || open.word(2) & !0x3_ffff != 0x0380_0000 {
        return None;
    }
    let end = crate::decode::target_index(start, open, 0x945, words.len()).ok()?;
    let sync = *words.get(end.checked_sub(1)?)?;
    let slot = open.bits(16, 8);
    (end > start + 2
        && sync.opcode() == 0x941
        && sync.predicate() == 7
        && sync.bits(16, 8) == slot
        && sync.word(1) == 0
        && sync.word(2) == 0x0380_0000)
        .then_some(Token {
            slot,
            sync: end - 1,
        })
}

pub(super) fn barrier(inst: &Inst, word: Word) -> bool {
    matches!(inst, Inst::Barrier)
        || match word.opcode() {
            0x948 | 0x992 | 0xb1d => true,
            // DEPBAR / LDGDEPBAR track async LDGSTS groups, which are lowered
            // synchronously as ordinary loads/stores in instruction order.
            0x91a => {
                !(word.word(0) == 0x791a && word.word(2) == 0 && word.word(1) & !0x7fff == 0x8000)
            }
            0x9af => !(word.word(0) == 0x79af && word.word(1) == 0 && word.word(2) == 0),
            _ => false,
        }
}

pub(super) fn observes_lane_order(inst: &Inst, word: Word) -> bool {
    matches!(
        inst,
        Inst::Mem { store: true, .. } | Inst::Atom { .. } | Inst::AttrStore { .. }
    ) || matches!(
        word.opcode(),
        0x386
            | 0x986
            | 0x98e
            | 0x9a8
            | 0x3a8
            | 0x3a9
            | 0xf8c
            | 0x38c
            | 0x38d
            | 0xfae
            | 0x388
            | 0x984
            | 0x988
            | 0xb9b
            | 0x324
            | 0x924
    )
}

fn confined_body(
    words: &[Word],
    instructions: &[Inst],
    start: usize,
    outer: Token,
    allow_nested: bool,
) -> Option<(Island, bool)> {
    let mut split = None;
    let mut nested = Vec::<Token>::new();
    let mut local_order = true;
    let mut private_dispatch = true;
    let mut complex = false;
    let mut straight = true;
    for at in start + 1..outer.sync {
        let word = words[at];
        let inst = &instructions[at];
        if barrier(inst, word) || (split.is_some() && collective(inst)) {
            return None;
        }
        private_dispatch &= !collective(inst) && !observes_lane_order(inst, word);
        match *inst {
            Inst::Branch { target, guard } if word.opcode() == 0x947 && word.bits(32, 2) <= 1 => {
                if let Some(split) = split {
                    if !(split + 1..=outer.sync).contains(&target) {
                        return None;
                    }
                    complex |= target <= at;
                    straight = false;
                } else if guard.is_always() || target != outer.sync {
                    return None;
                } else {
                    split = Some(at);
                }
            }
            Inst::Branch { .. } | Inst::Indirect { .. } | Inst::Exit { .. } | Inst::Kill { .. } => {
                return None;
            }
            _ => {}
        }
        match word.opcode() {
            0x945 if split.is_some() => {
                let inner = token(words, at)?;
                let enclosing = nested.last().copied().unwrap_or(outer);
                if inner.sync >= enclosing.sync
                    || inner.slot == outer.slot
                    || nested.iter().any(|token| token.slot == inner.slot)
                {
                    return None;
                }
                complex = true;
                nested.push(inner);
            }
            0x941 if nested.last().is_some_and(|token| token.sync == at) => {
                nested.pop();
            }
            0x942
                if word.word(1) == 0
                    && word.word(2) == 0x0380_0000
                    && nested.iter().any(|token| token.slot == word.bits(16, 8)) => {}
            0x941 | 0x942 | 0x945 => return None,
            _ => {}
        }
        if split.is_some() {
            local_order &= !observes_lane_order(inst, word);
        }
    }
    // Erasing nested tokens is only safe when their internal scheduling
    // cannot change another lane's result. The outer structured merge still
    // waits for all participants before the convergence-sensitive consumer.
    if complex && (!allow_nested || !local_order || !nested.is_empty()) {
        return None;
    }
    Some((
        Island {
            end: outer.sync + 1,
            body: IslandBody::Guarded {
                split: split?,
                straight,
            },
        },
        complex && private_dispatch,
    ))
}

fn reaches_collective(
    instructions: &[Inst],
    islands: &BTreeMap<usize, Island>,
    mut at: usize,
) -> bool {
    while let Some(inst) = instructions.get(at) {
        if collective(inst) {
            return true;
        }
        if let Some(island) = islands.get(&at) {
            at = island.end;
        } else if matches!(
            inst,
            Inst::Branch { .. } | Inst::Indirect { .. } | Inst::Exit { .. } | Inst::Kill { .. }
        ) {
            return false;
        } else {
            at += 1;
        }
    }
    false
}

pub(in crate::emit) fn prove(
    words: &[Word],
    instructions: &[Inst],
    constant_targets: Option<&ConstantTargets>,
    compute: bool,
    private_dispatch: bool,
) -> BTreeMap<usize, Island> {
    let mut incoming = BTreeMap::<usize, Vec<usize>>::new();
    for (from, inst) in instructions.iter().enumerate() {
        if let Inst::Branch { target, .. } = *inst {
            incoming.entry(target).or_default().push(from);
        }
    }
    let mut islands = BTreeMap::new();
    // Work backwards so a closed scope may rejoin through another closed
    // scope before the first ballot or shuffle.
    for start in (0..words.len()).rev() {
        let Some(outer) = token(words, start) else {
            continue;
        };
        let end = outer.sync + 1;
        let body = start..end;
        if incoming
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
        let Some((mut island, private_body)) =
            confined_body(words, instructions, start, outer, compute)
        else {
            continue;
        };
        // A closed straight arm has no internal PC to dispatch. Its explicit
        // token supplies the join even when there is no following collective.
        let IslandBody::Guarded { straight, .. } = &mut island.body else {
            unreachable!();
        };
        *straight &= compute;
        if *straight || reaches_collective(instructions, &islands, end) {
            islands.insert(start, island);
        } else if compute && private_body && private_dispatch {
            // A private cyclic or nested body already proves one entry, one exact
            // outer BSYNC exit and no observable lane ordering, including the
            // prefix before its first split. Its original
            // PC cases can stay local even without a following collective.
            // Do not strand the surrounding source in that same large switch.
            // Closed also requires the completed shared-barrier plan to keep
            // this interval free of injected convergence-sensitive operations.
            island.body = IslandBody::Closed;
            islands.insert(start, island);
        }
    }
    let mut previous_end = 0;
    islands.retain(|&start, island| {
        if start < previous_end {
            return false;
        }
        previous_end = island.end;
        true
    });
    islands
}
