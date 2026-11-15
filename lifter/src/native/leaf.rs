//! Effects of native entries that cannot cross a host or dispatch boundary.
use super::a64::ir::{Control, Insn, Stmt};
use super::registers::{used_fields, written_field};
use cranelift_codegen::ir::FuncRef;
use cranelift_module::FuncId;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(super) struct Fields {
    pub used: BTreeSet<usize>,
    pub written: BTreeSet<usize>,
}

impl Fields {
    pub fn new(insns: &BTreeMap<u64, Insn>) -> Self {
        Self {
            used: used_fields(insns),
            written: insns
                .values()
                .flat_map(|insn| &insn.stmts)
                .filter_map(written_field)
                .collect(),
        }
    }
}

pub(super) struct Leaf {
    pub function: FuncId,
    pub fields: Arc<Fields>,
}

pub(super) struct LeafCall {
    pub function: FuncRef,
    pub fields: Arc<Fields>,
}

/// A leaf has no callbacks or dispatch exits, including external fallthrough.
/// Check the complete reachable region, never just its final instruction.
pub fn is_leaf(insns: &BTreeMap<u64, Insn>) -> bool {
    !insns.is_empty()
        && insns.values().all(|insn| {
            if insn
                .stmts
                .iter()
                .any(|stmt| matches!(stmt, Stmt::Call(_) | Stmt::CallIndirect(_) | Stmt::Svc(_)))
            {
                return false;
            }
            match insn.control() {
                Control::Fallthrough => insns.contains_key(&insn.next()),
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
