//! Bound native relative returns by their real caller link and callee epilogue.
//! Unknown indirect control still needs instruction-granular dispatch.
use crate::{
    decode::{Dest, Inst},
    instruction::Word,
};
use std::collections::BTreeSet;

pub(crate) fn targets(words: &[Word], insts: &[Inst]) -> Option<BTreeSet<usize>> {
    if !insts
        .iter()
        .any(|inst| matches!(inst, Inst::Indirect { .. }))
    {
        return Some(BTreeSet::new());
    }
    let mut returns = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for (call, _) in words
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, word)| word.opcode() == 0x944)
    {
        let Inst::Branch { target, guard } = insts[call] else {
            return None;
        };
        if !guard.is_always() || call == 0 {
            return None;
        }
        let previous = words[call - 1];
        let link = previous.bits(16, 8) as u8;
        if previous.opcode() != 0x802
            || previous.predicate() != 7
            || previous.bits(72, 4) != 15
            || link == 255
            || previous.word(1) as usize != (call + 1) * 16
        {
            return None;
        }
        if target == 0 {
            return None;
        }
        let closed_entry = match insts[target - 1] {
            Inst::Exit { guard, condition } => guard.is_always() && condition.is_always(),
            Inst::Kill { guard } | Inst::Indirect { guard, .. } => guard.is_always(),
            Inst::Branch { guard, .. } => guard.is_always() && words[target - 1].opcode() != 0x944,
            _ => false,
        };
        if !closed_entry {
            return None;
        }
        let ret = (target..insts.len()).find(|&at| matches!(insts[at], Inst::Indirect { .. }))?;
        let Inst::Indirect {
            reg,
            guard,
            uniform: false,
        } = insts[ret]
        else {
            return None;
        };
        if words[ret].opcode() != 0x950
            || !guard.is_always()
            || relative(words[ret]) + (ret as i64 + 1) * 16 != 0
        {
            return None;
        }
        let mut alias = (reg == link).then_some(target);
        for at in target..ret {
            match insts[at] {
                Inst::Alu {
                    dest: Dest::Reg(dest),
                    ..
                }
                | Inst::Sel {
                    dest: Dest::Reg(dest),
                    ..
                }
                | Inst::Special {
                    dest: Dest::Reg(dest),
                    ..
                } => {
                    if dest == link {
                        return None;
                    }
                    if dest == reg {
                        alias = (words[at].opcode() == 0x202
                            && words[at].predicate() == 7
                            && words[at].bits(32, 8) == u32::from(link))
                        .then_some(at);
                    }
                }
                Inst::Alu {
                    dest: Dest::Ur(_), ..
                }
                | Inst::Sel {
                    dest: Dest::Ur(_), ..
                }
                | Inst::Special {
                    dest: Dest::Ur(_), ..
                }
                | Inst::Nop
                | Inst::SetPred { .. }
                | Inst::Plop { .. } => {}
                Inst::Native { word, .. } if matches!(word.opcode(), 0x234 | 0x434 | 0x634) => {}
                Inst::Native { word, .. } if matches!(word.opcode(), 0x232 | 0x832 | 0xa32) => {
                    let dest = word.bits(16, 8) as u8;
                    if dest == link {
                        return None;
                    }
                    if dest == reg {
                        alias = None;
                    }
                }
                Inst::Branch { target: next, .. }
                    if words[at].opcode() != 0x944 && next > at && next <= ret => {}
                // No guessed vector destinations, nested calls, source loops or
                // terminating paths inside the proven return-link lifetime.
                _ => return None,
            }
        }
        let alias = alias?;
        for (at, instruction) in insts.iter().enumerate() {
            if let Inst::Branch { target: next, .. } = *instruction {
                if (at < target || at > ret)
                    && next >= target
                    && next <= ret
                    && (next != target || words[at].opcode() != 0x944)
                {
                    return None;
                }
                if at >= target && at < alias && next > alias && next <= ret {
                    return None;
                }
            }
        }
        returns.insert(ret);
        targets.insert(call + 1);
    }
    if insts
        .iter()
        .enumerate()
        .any(|(at, inst)| matches!(inst, Inst::Indirect { .. }) && !returns.contains(&at))
    {
        return None;
    }
    Some(targets)
}

fn relative(word: Word) -> i64 {
    let raw = u64::from(word.word(1)) | ((u64::from(word.word(2)) & 0x3ffff) << 32);
    ((raw << 14) as i64) >> 14
}
