// Reachability worklist adapted from Echora echora-lift/src/codegen.rs,
// 16a34a6ecc027faafc7b653a3ab115e437d0ec5a, GPL-3.0-or-later.
// CodeSpace word access adapted from Kirikae discover.rs, MIT (see LICENSE-Kirikae).
use super::a64::{
    self,
    ir::{Control, Insn},
};
use super::control::{self, Continuations};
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
    admit_continuations(space, entry, end, continuations).map(|(insns, _)| insns)
}

pub(super) fn admit_continuations(
    space: &CodeSpace<'_>,
    entry: u64,
    end: u64,
    continuations: &Continuations,
) -> Result<(BTreeMap<u64, Insn>, BTreeMap<u64, Vec<Insn>>), String> {
    continuations.validate(entry, end)?;
    let patches = super::patch::decode(space, continuations)?;
    let insns = discover_region(space, entry, end, usize::MAX, continuations, true)?;
    Ok((insns, patches))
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
    let all_local = continuations.entire_entry();
    let mut pending = if all_local {
        (entry..end).step_by(4).collect()
    } else {
        VecDeque::from([entry])
    };
    let mut instructions = BTreeMap::new();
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
        let insn = if exact_error {
            route_insn(pc, word).map_err(describe)?
        } else {
            let insn = a64::lift(pc, word).ok_or_else(|| describe("instruction class".into()))?;
            if insn.control() == Control::Undefined {
                return Err(describe("undefined control".into()));
            }
            super::validate::instruction(&insn).map_err(describe)?;
            insn
        };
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
        if !all_local {
            control::successors(&insn, continuations).for_each(|target| pending.push_back(target));
        }
        instructions.insert(pc, insn);
    }
    Ok(instructions)
}

pub(super) fn route_insn(pc: u64, word: u32) -> Result<Insn, String> {
    use a64::ir::{Stmt, Trap};
    if let Some(insn) = a64::extended::lift(pc, word) {
        return Ok(insn);
    }
    if let Some(insn) = a64::lift(pc, word) {
        if insn.control() != Control::Undefined && super::validate::instruction(&insn).is_ok() {
            return Ok(insn);
        }
    }
    if let Some(insn) = a64::fp::lift(pc, word) {
        return Ok(insn);
    }
    if let Some(insn) = a64::vector_copy::lift(pc, word) {
        return Ok(insn);
    }
    let stmt = if let Some(op) = crate::runtime::operation(word) {
        if matches!(
            op,
            crate::runtime::Operation::VectorFpMisc | crate::runtime::Operation::ScalarFp
        ) && let Some(insn) =
            a64::fp_status::lift(pc, word, op == crate::runtime::Operation::ScalarFp)
        {
            return Ok(insn);
        }
        if matches!(
            op,
            crate::runtime::Operation::VectorFpMisc | crate::runtime::Operation::ScalarFp
        ) && let Some(insn) = a64::fp::lift_int_cast(pc, word)
        {
            return Ok(insn);
        }
        if op == crate::runtime::Operation::VectorMemory
            && let Some(insn) = a64::vector_memory::lift(pc, word)
        {
            return Ok(insn);
        }
        if op == crate::runtime::Operation::VectorFpMisc
            && let Some(insn) = a64::fp::lift_misc(pc, word)
        {
            return Ok(insn);
        }
        if let Some(insn) = a64::vector_int::lift(pc, word, op) {
            return Ok(insn);
        }
        Stmt::CpuOp(op)
    } else if word & 0xffe0_001f == 0xd420_0000 {
        Stmt::Trap(Trap::Break(((word >> 5) & 0xffff) as u16))
    } else if is_unallocated_trap(word) {
        // Only original unallocated top-level classes get UDF trap semantics.
        // Valid but unlowered opcodes fail compilation instead of trapping.
        Stmt::Trap(Trap::Undefined)
    } else {
        return Err(format!("unsupported Rust lowering ({word:#010x})"));
    };
    Ok(Insn {
        addr: pc,
        word,
        stmts: vec![stmt],
    })
}

fn is_unallocated_trap(word: u32) -> bool {
    let class = (word >> 25) & 0xf;
    (class & 0b1110) != 0b1000
        && (class & 0b1110) != 0b1010
        && (class & 0b0101) != 0b0100
        && (class & 0b0111) != 0b0101
        && (class & 0b0111) != 0b0111
}
