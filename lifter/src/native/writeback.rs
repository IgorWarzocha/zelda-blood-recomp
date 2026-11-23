//! Private Cpu fields that may differ from memory at each region edge.
use super::a64::ir::{Control, Insn, Stmt};
use super::leaf::LeafCall;
use super::registers::written_field;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) type Dirty = BTreeSet<usize>;

pub(super) fn incoming(
    insns: &BTreeMap<u64, Insn>,
    leaves: &BTreeMap<u64, LeafCall>,
) -> BTreeMap<u64, Dirty> {
    let mut states: BTreeMap<_, _> = insns.keys().map(|pc| (*pc, Dirty::new())).collect();
    let mut pending: VecDeque<_> = insns.keys().copied().collect();
    let mut queued: BTreeSet<_> = insns.keys().copied().collect();
    while let Some(pc) = pending.pop_front() {
        queued.remove(&pc);
        let insn = &insns[&pc];
        let mut dirty = states[&pc].clone();
        for stmt in &insn.stmts {
            if let Some(off) = written_field(stmt) {
                dirty.insert(off);
            }
            match stmt {
                Stmt::Call(target) if leaves.contains_key(target) => {
                    dirty.retain(|off| !leaves[target].fields.used.contains(off));
                }
                Stmt::Call(_)
                | Stmt::CallIndirect(_)
                | Stmt::Svc(_)
                | Stmt::CpuOp(_)
                | Stmt::Service { .. } => {
                    // The callback sees every preceding write and reloads the
                    // complete used register set. Its returned memory is current.
                    dirty.clear();
                }
                _ => {}
            }
        }
        let successors = match insn.control() {
            Control::Jump(target) => [Some(target), None],
            Control::JumpIf(target) => [Some(target), Some(insn.next())],
            Control::Fallthrough | Control::Call(_) | Control::CallIndirect => {
                [Some(insn.next()), None]
            }
            _ => [None, None],
        };
        for target in successors.into_iter().flatten() {
            let target_dirty = states.entry(target).or_default();
            let previous = target_dirty.len();
            target_dirty.extend(&dirty);
            if target_dirty.len() != previous
                && insns.contains_key(&target)
                && queued.insert(target)
            {
                pending.push_back(target);
            }
        }
    }
    // Joins union all reachable predecessors, including backedges. External
    // edges share the same union because the emitter shares their exit block.
    states
}
