//! Reload a private Cpu field only when native code must read or republish it
//! before a definite overwrite. A callback itself sees already current memory.
use super::{
    a64::ir::{Control, Insn, Stmt},
    leaf::LeafCall,
    register_effects::{read_fields, written_fields},
    writeback::CpuFields,
};
use std::collections::{BTreeMap, VecDeque};

pub(super) fn after_calls(
    insns: &BTreeMap<u64, Insn>,
    leaves: &BTreeMap<u64, LeafCall>,
    dirty: &BTreeMap<u64, CpuFields>,
) -> BTreeMap<u64, CpuFields> {
    // Most entries have only local arithmetic and native returns.
    // Don't build a second CFG for bodies with no returning boundary.
    if !insns.values().any(is_reload_site) {
        return BTreeMap::new();
    }
    let ids: BTreeMap<_, _> = insns.keys().enumerate().map(|(i, &pc)| (pc, i)).collect();
    let mut predecessors = vec![Vec::new(); ids.len()];
    let mut nodes = Vec::with_capacity(ids.len());
    for (&pc, insn) in insns {
        let index = nodes.len();
        let mut observer = CpuFields::default();
        let targets = match insn.control() {
            Control::Jump(target) => [Some(target), None],
            Control::JumpIf(target) => [Some(target), Some(insn.next())],
            Control::Fallthrough | Control::Call(_) | Control::CallIndirect => {
                [Some(insn.next()), None]
            }
            _ => {
                observer = dirty[&pc];
                [None, None]
            }
        };
        let edges = targets.map(|p| {
            p.and_then(|target| {
                if let Some(&id) = ids.get(&target) {
                    predecessors[id].push(index);
                    Some(id)
                } else {
                    observer.union(dirty[&target]);
                    None
                }
            })
        });

        let mut before = dirty[&pc];
        let mut reads_before = CpuFields::default();
        let mut kill = CpuFields::default();
        let mut replaces_all = false;
        for stmt in &insn.stmts {
            let writes: CpuFields = written_fields(stmt).collect();
            let mut reads = read_fields(stmt);
            let complete = match stmt {
                Stmt::Call(target) => !leaves.contains_key(target),
                Stmt::CallIndirect(_) | Stmt::Svc(_) | Stmt::CpuOp(_) | Stmt::Service { .. } => {
                    true
                }
                _ => false,
            };
            if complete
                || matches!(
                    stmt,
                    Stmt::Call(_)
                        | Stmt::ZeroPair(_)
                        | Stmt::Trap(_)
                        | Stmt::Return(_)
                        | Stmt::JumpIndirect(_)
                )
            {
                reads.union(before);
            }
            if complete {
                before.clear();
            } else if let Stmt::Call(target) = stmt {
                before = before.difference(leaves[target].fields.used);
            }
            before.union(writes);
            if !replaces_all {
                reads_before.union(reads.difference(kill));
            }
            kill.union(writes);
            replaces_all |= complete;
        }
        nodes.push(Node {
            edges,
            observer,
            reads_before,
            kill,
            replaces_all,
        });
    }

    let mut needs = vec![CpuFields::default(); ids.len()];
    let mut pending: VecDeque<_> = (0..ids.len()).rev().collect();
    let mut queued = vec![true; ids.len()];
    while let Some(id) = pending.pop_front() {
        queued[id] = false;
        let node = &nodes[id];
        let next = node.needs_in(&needs);
        if needs[id].union(next) {
            for &p in &predecessors[id] {
                if !queued[p] {
                    queued[p] = true;
                    pending.push_back(p);
                }
            }
        }
    }

    // Only reload cuts at the last statement are reduced. Other services
    // can consume intra-instruction temporaries or write a register later.
    insns
        .iter()
        .filter(|(_, insn)| is_reload_site(insn))
        .map(|(&pc, _)| (pc, nodes[ids[&pc]].needs_out(&needs)))
        .collect()
}

fn is_reload_site(insn: &Insn) -> bool {
    matches!(
        insn.stmts.last(),
        Some(Stmt::Call(_) | Stmt::CallIndirect(_) | Stmt::Svc(_) | Stmt::CpuOp(_))
    )
}

struct Node {
    edges: [Option<usize>; 2],
    observer: CpuFields,
    reads_before: CpuFields,
    kill: CpuFields,
    replaces_all: bool,
}

impl Node {
    fn needs_out(&self, states: &[CpuFields]) -> CpuFields {
        let mut live = self.observer;
        for id in self.edges.into_iter().flatten() {
            live.union(states[id]);
        }
        live
    }

    fn needs_in(&self, states: &[CpuFields]) -> CpuFields {
        let mut live = self.reads_before;
        if !self.replaces_all {
            live.union(self.needs_out(states).difference(self.kill));
        }
        live
    }
}
