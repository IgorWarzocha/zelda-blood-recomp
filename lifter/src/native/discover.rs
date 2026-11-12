// Reachability worklist adapted from Echora echora-lift/src/codegen.rs,
// 16a34a6ecc027faafc7b653a3ab115e437d0ec5a, GPL-3.0-or-later.
// CodeSpace word access adapted from Kirikae discover.rs, MIT (see LICENSE-Kirikae).
use super::a64::{
    self,
    ir::{Control, Insn},
};
use std::collections::{BTreeMap, VecDeque};

pub struct CodeSpace<'a> {
    pub base: u64,
    pub bytes: &'a [u8],
}

impl CodeSpace<'_> {
    pub fn word(&self, pc: u64) -> Option<u32> {
        if pc & 3 != 0 {
            return None;
        }
        let at = usize::try_from(pc.checked_sub(self.base)?).ok()?;
        Some(u32::from_le_bytes(
            self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
    }
}

/// Discover a closed leaf region. Bounds are entry-table metadata, not guessed
/// returns. Any unsupported reachable path rejects the complete native entry.
pub fn discover(
    space: &CodeSpace<'_>,
    entry: u64,
    end: u64,
    limit: usize,
) -> Result<BTreeMap<u64, Insn>, String> {
    let mut pending = VecDeque::from([entry]);
    let mut instructions = BTreeMap::new();
    while let Some(pc) = pending.pop_front() {
        if instructions.contains_key(&pc) {
            continue;
        }
        if pc < entry || pc >= end {
            return Err("external edge".into());
        }
        if instructions.len() == limit {
            return Err("region instruction limit".into());
        }
        let word = space.word(pc).ok_or("unreadable instruction")?;
        let insn = a64::lift(pc, word).ok_or("instruction class")?;
        match insn.control() {
            Control::Jump(target) => pending.push_back(target),
            Control::JumpIf(target) => {
                pending.push_back(target);
                pending.push_back(pc + 4);
            }
            Control::Fallthrough => pending.push_back(pc + 4),
            Control::Return if word == 0xd65f03c0 => {}
            _ => return Err("non-leaf control or nonstandard return".into()),
        }
        super::validate::instruction(&insn)?;
        instructions.insert(pc, insn);
    }
    Ok(instructions)
}
