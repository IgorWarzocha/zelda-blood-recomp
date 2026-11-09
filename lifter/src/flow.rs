//! Successors of a straight run of lifted instructions.
//!
//! The last entry is the fall-through sentinel. A conditional branch records
//! its target and the next instruction. An unresolved `br` has no edges;
//! pass its table in `br_targets` when one was resolved.

use crate::FlagError;
use crate::insn::Insn;

pub fn successors(
    insns: &[Insn],
    entry: u64,
    end: u64,
    br_targets: &[Vec<u64>],
) -> Result<Vec<Vec<usize>>, FlagError> {
    if br_targets.len() != insns.len() || end < entry {
        return Err(FlagError::Shape);
    }
    let mut succ = Vec::with_capacity(insns.len() + 1);
    for (index, insn) in insns.iter().enumerate() {
        let next = match insn {
            Insn::Op { .. } | Insn::Asm(_) | Insn::Bl { .. } | Insn::Blr { .. } => {
                vec![index + 1]
            }
            Insn::B { target } => in_function(*target, entry, end, insns.len())?,
            Insn::BCond { target, .. } => {
                let mut edges = in_function(*target, entry, end, insns.len())?;
                edges.push(index + 1);
                edges
            }
            Insn::Br { .. } => {
                let mut edges = Vec::new();
                for &target in &br_targets[index] {
                    edges.extend(in_function(target, entry, end, insns.len())?);
                }
                edges
            }
            Insn::Ret | Insn::Trap { .. } => Vec::new(),
        };
        succ.push(next);
    }
    succ.push(Vec::new());
    Ok(succ)
}

fn in_function(target: u64, entry: u64, end: u64, len: usize) -> Result<Vec<usize>, FlagError> {
    if target < entry || target >= end {
        return Ok(Vec::new());
    }
    let index = ((target - entry) / 4) as usize;
    if index >= len {
        return Err(FlagError::Index(index));
    }
    Ok(vec![index])
}
