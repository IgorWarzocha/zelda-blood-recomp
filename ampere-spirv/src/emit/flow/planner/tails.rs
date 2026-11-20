//! Two disjoint scalar exit tails that end at the same forward join.
use super::*;
use crate::decode::Alu;

impl ExitTails {
    pub(super) fn prove(
        instructions: &[Inst],
        edges: &BTreeMap<usize, Vec<usize>>,
        index: &Edges,
        calls: &BTreeMap<usize, Call>,
        interval: Loop,
        alternate: usize,
        end: usize,
    ) -> Option<Self> {
        let primary = interval.end();
        let jump = alternate - 1;
        let Inst::Branch {
            target: join,
            guard,
        } = instructions[jump]
        else {
            return None;
        };
        if !guard.is_always() || join <= alternate || join > end {
            return None;
        }
        // Crossing an enclosing loop's continue or exiting into either
        // tail from a different region cannot be expressed by this selection.
        if index
            .incoming
            .query(primary..join)
            .outside(interval.header..join)
        {
            return None;
        }
        let mut primary_entered = false;
        for (_, targets) in edges.range(interval.header..primary) {
            for &target in targets {
                match target {
                    t if (interval.header..primary).contains(&t) || t == alternate => {}
                    t if t == primary => primary_entered = true,
                    _ => return None,
                }
            }
        }
        if !primary_entered
            || calls.range(interval.header..join).next().is_some()
            || !instructions[interval.header..join]
                .iter()
                .all(scalar_control)
            || (primary..jump).chain(alternate..join).any(|at| {
                !edges
                    .get(&at)
                    .is_some_and(|next| next.as_slice() == [at + 1])
                    || matches!(instructions[at], Inst::Branch { .. })
            })
            || !edges
                .get(&jump)
                .is_some_and(|next| next.as_slice() == [join])
        {
            return None;
        }
        Some(Self { alternate, join })
    }
}

fn scalar_control(instruction: &Inst) -> bool {
    match *instruction {
        // There is no general mask equivalence proof across a changed loop
        // join. Admit only operations with no inter-lane dependencies here.
        Inst::Native { word, .. } => match word.opcode() {
            0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 // IADD3
            | 0x209 | 0x809 | 0xa09 | 0xc09 // FMNMX
            | 0x81c | 0x89c // PLOP3
            => true,
            // Explicit level (not a quad derivative).
            0xb60 | 0xf60 | 0x361 => matches!(word.bits(87, 3), 1 | 3 | 7),
            _ => false,
        },
        Inst::Alu { op, .. } => !matches!(op, Alu::Redux),
        Inst::Nop
        | Inst::ZeroRegs { .. }
        | Inst::SetPred { .. }
        | Inst::Sel { .. }
        | Inst::Plop { .. }
        | Inst::Prmt { .. }
        | Inst::P2r { .. }
        | Inst::R2p { .. }
        | Inst::Branch { .. } => true,
        _ => false,
    }
}
