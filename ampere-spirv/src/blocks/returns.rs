//! Bound native relative returns by their real caller link and callee epilogue.
//! Unknown indirect control still needs instruction-granular dispatch.
use crate::{decode::Inst, instruction::Word};
use std::collections::{BTreeMap, BTreeSet};
mod caller;
mod writes;

#[derive(Clone, Copy)]
pub(crate) struct Call {
    pub target: usize,
    pub returned: usize,
}

pub(crate) fn targets(words: &[Word], insts: &[Inst]) -> Option<BTreeSet<usize>> {
    calls(words, insts).map(|calls| calls.keys().map(|call| call + 1).collect())
}

pub(crate) fn calls(words: &[Word], insts: &[Inst]) -> Option<BTreeMap<usize, Call>> {
    if words.len() != insts.len() {
        return None;
    }
    if !insts
        .iter()
        .any(|inst| matches!(inst, Inst::Indirect { .. }))
    {
        return Some(BTreeMap::new());
    }
    let mut returns = BTreeSet::new();
    let mut calls = BTreeMap::new();
    for (call, _) in words
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, word)| word.opcode() == 0x944)
    {
        let Inst::Branch { target, .. } = insts[call] else {
            return None;
        };
        if call == 0 {
            return None;
        }
        let link = caller::link(words, insts, call)?;
        if target == 0 || target >= insts.len() {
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
            if let Inst::Branch { target: next, .. } = insts[at] {
                if words[at].opcode() == 0x944 || next < target || next > ret {
                    return None;
                }
                continue;
            }
            if !writes::preserves(&insts[at], link) {
                return None;
            }
            if !writes::preserves(&insts[at], reg) {
                alias = (words[at].opcode() == 0x202
                    && words[at].predicate() == 7
                    && words[at].bits(32, 8) == u32::from(link))
                .then_some(at);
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
        calls.insert(
            call,
            Call {
                target,
                returned: ret,
            },
        );
    }
    if insts
        .iter()
        .enumerate()
        .any(|(at, inst)| matches!(inst, Inst::Indirect { .. }) && !returns.contains(&at))
    {
        return None;
    }
    Some(calls)
}

fn relative(word: Word) -> i64 {
    let raw = u64::from(word.word(1)) | ((u64::from(word.word(2)) & 0x3ffff) << 32);
    ((raw << 14) as i64) >> 14
}
