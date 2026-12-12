//! Original entries proved to return directly, without external tails.
use super::a64::ir::{Control, Insn, Stmt};
use cranelift_codegen::ir::FuncRef;
use cranelift_module::FuncId;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(super) struct Leaf {
    pub function: FuncId,
    pub depth: usize,
}

pub(super) struct LeafCall {
    pub function: FuncRef,
    pub leaf: bool,
}

pub(super) fn closed_depth(
    insns: &BTreeMap<u64, Insn>,
    defined: &BTreeMap<u64, Leaf>,
) -> Option<usize> {
    if !closed_body(insns) {
        return None;
    }
    let mut depth = 0;
    for target in direct_call_targets(insns) {
        depth = depth.max(defined.get(&target)?.depth + 1);
    }
    (depth <= super::call_graph::MAX_DEPTH).then_some(depth)
}

/// A leaf has no callbacks or dispatch exits, including external fallthrough.
/// Check the complete reachable region, never just its final instruction.
pub fn is_leaf(insns: &BTreeMap<u64, Insn>) -> bool {
    closed_body(insns) && direct_call_targets(insns).next().is_none()
}

pub(super) fn closed_body(insns: &BTreeMap<u64, Insn>) -> bool {
    !insns.is_empty()
        && insns.values().all(|insn| {
            if insn.stmts.iter().any(|stmt| {
                matches!(
                    stmt,
                    Stmt::CallIndirect(_) | Stmt::Svc(_) | Stmt::CpuOp(_) | Stmt::Service { .. }
                )
            }) {
                return false;
            }
            match insn.control() {
                Control::Fallthrough | Control::Call(_) => insns.contains_key(&insn.next()),
                Control::Jump(target) => insns.contains_key(&target),
                Control::JumpIf(target) => {
                    insns.contains_key(&target) && insns.contains_key(&insn.next())
                }
                Control::Return => matches!(insn.word, 0xd65f_03c0 | 0xd65f_0bff | 0xd65f_0fff),
                _ => false,
            }
        })
}

pub fn direct_call_targets(insns: &BTreeMap<u64, Insn>) -> impl Iterator<Item = u64> + '_ {
    insns
        .values()
        .flat_map(|insn| &insn.stmts)
        .filter_map(|stmt| match stmt {
            Stmt::Call(target) => Some(*target),
            _ => None,
        })
}
