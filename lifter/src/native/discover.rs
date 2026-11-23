// Reachability worklist adapted from Echora echora-lift/src/codegen.rs,
// 16a34a6ecc027faafc7b653a3ab115e437d0ec5a, GPL-3.0-or-later.
// CodeSpace word access adapted from Kirikae discover.rs, MIT (see LICENSE-Kirikae).
use super::a64::{
    self,
    ir::{Control, Insn},
};
use super::control::{self, Continuations, Successors};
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

/// Discover a region between real entry boundaries. External edges leave via
/// the GuestFn shim; calls return through the continuation island. Unsupported
/// reachable instructions reject the complete entry.
pub fn discover(
    space: &CodeSpace<'_>,
    entry: u64,
    end: u64,
    limit: usize,
) -> Result<BTreeMap<u64, Insn>, String> {
    discover_region(space, entry, end, limit, &Continuations::default(), false)
}

/// Admit the declared control graph without imposing a function size policy.
pub fn discover_continuations(
    space: &CodeSpace<'_>,
    entry: u64,
    end: u64,
    continuations: &Continuations,
) -> Result<BTreeMap<u64, Insn>, String> {
    continuations.validate(entry, end)?;
    discover_region(space, entry, end, usize::MAX, continuations, true)
}

fn discover_region(
    space: &CodeSpace<'_>,
    entry: u64,
    end: u64,
    limit: usize,
    continuations: &Continuations,
    exact_error: bool,
) -> Result<BTreeMap<u64, Insn>, String> {
    if entry >= end || entry & 3 != 0 || end & 3 != 0 || limit == 0 {
        return Err("invalid native region bounds".into());
    }
    let mut pending = VecDeque::from([entry]);
    let mut instructions = BTreeMap::new();
    let mut queued_entire_entry = false;
    while let Some(pc) = pending.pop_front() {
        if instructions.contains_key(&pc) {
            continue;
        }
        if pc < entry || pc >= end {
            continue;
        }
        if instructions.len() == limit {
            return Err("region instruction limit".into());
        }
        let word = space.word(pc).ok_or("unreadable instruction")?;
        let describe = |reason: String| {
            if exact_error {
                format!("{pc:#x} ({word:08x}): {reason}")
            } else {
                reason
            }
        };
        let insn = a64::lift(pc, word).ok_or_else(|| describe("instruction class".into()))?;
        if continuations.at(pc).is_some() && insn.control() != Control::JumpIndirect {
            return Err(format!("{pc:#x}: declared computed branch is not a BR"));
        }
        if continuations.is_longjmp(pc) && insn.control() != Control::JumpIndirect {
            return Err(format!("{pc:#x}: declared longjmp is not a BR"));
        }
        if let Some(target) = continuations.setjmp_target(pc) {
            if insn.control() != Control::Call(target) {
                return Err(format!(
                    "{pc:#x}: declared setjmp does not match BL target {target:#x}"
                ));
            }
        }
        if let Some(head) = continuations.spin_target(pc) {
            if !matches!(insn.control(), Control::Jump(t) | Control::JumpIf(t) if t == head) {
                return Err(format!(
                    "{pc:#x}: spin gate does not match branch head {head:#x}"
                ));
            }
        }
        if insn.control() == Control::Undefined {
            return Err(describe("undefined control".into()));
        }
        super::validate::instruction(&insn).map_err(describe)?;
        let successors = control::successors(&insn, continuations, entry, end);
        if matches!(successors, Successors::EntireEntry { .. }) {
            if !queued_entire_entry {
                queued_entire_entry = true;
                pending.clear();
                successors.for_each(|target| pending.push_back(target));
            }
        } else if !queued_entire_entry {
            successors.for_each(|target| pending.push_back(target));
        }
        instructions.insert(pc, insn);
    }
    Ok(instructions)
}
