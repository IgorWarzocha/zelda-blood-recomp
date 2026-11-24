//! Effects of native entries that cannot cross a host or dispatch boundary.
use super::a64::ir::{Control, Insn, Stmt};
use super::{
    register_effects::{used_by, written_fields},
    writeback::CpuFields,
};
use cranelift_codegen::ir::FuncRef;
use cranelift_module::FuncId;
use std::{collections::BTreeMap, sync::Arc};

pub(super) struct Fields {
    pub used: CpuFields,
    pub written: CpuFields,
    pub leaf: bool,
    pub depth: usize,
}

impl Fields {
    pub fn new(insns: &BTreeMap<u64, Insn>) -> Self {
        Self {
            used: used_by(insns.values()),
            written: insns
                .values()
                .flat_map(|insn| &insn.stmts)
                .flat_map(written_fields)
                .collect(),
            leaf: is_leaf(insns),
            depth: 0,
        }
    }

    pub fn closed(insns: &BTreeMap<u64, Insn>, defined: &BTreeMap<u64, Leaf>) -> Option<Self> {
        if !closed_body(insns) {
            return None;
        }
        let mut fields = Self::new(insns);
        for target in direct_call_targets(insns) {
            let callee = defined.get(&target)?;
            fields.include(&callee.fields);
        }
        (fields.depth <= super::call_graph::MAX_DEPTH).then_some(fields)
    }

    pub fn include(&mut self, callee: &Self) {
        self.used.union(callee.used);
        self.written.union(callee.written);
        self.depth = self.depth.max(callee.depth + 1);
    }
}

#[derive(Clone)]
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
    closed_body(insns) && direct_call_targets(insns).next().is_none()
}

pub(super) fn closed_body(insns: &BTreeMap<u64, Insn>) -> bool {
    !insns.is_empty()
        && insns.values().all(|insn| {
            if insn.stmts.iter().any(|stmt| {
                matches!(
                    stmt,
                    Stmt::CallIndirect(_)
                        | Stmt::Svc(_)
                        | Stmt::CpuOp(_)
                        | Stmt::Service { .. }
                        | Stmt::ZeroPair(_)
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
