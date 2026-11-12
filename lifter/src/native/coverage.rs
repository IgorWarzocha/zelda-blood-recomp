//! Static instruction-site inventory, never a claim of runtime execution.
use super::a64::ir::{Control, Insn, Stmt};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default)]
pub struct RegionCoverage {
    pub instructions: usize,
    pub direct_calls: usize,
    pub indirect_calls: usize,
    pub svc_sites: usize,
    pub external_tails: usize,
    pub indirect_tails: usize,
}

impl RegionCoverage {
    pub fn add(&mut self, other: Self) {
        self.instructions += other.instructions;
        self.direct_calls += other.direct_calls;
        self.indirect_calls += other.indirect_calls;
        self.svc_sites += other.svc_sites;
        self.external_tails += other.external_tails;
        self.indirect_tails += other.indirect_tails;
    }
}

pub(super) fn inventory(insns: &BTreeMap<u64, Insn>) -> RegionCoverage {
    let mut counts = RegionCoverage {
        instructions: insns.len(),
        ..Default::default()
    };
    for insn in insns.values() {
        for stmt in &insn.stmts {
            match stmt {
                Stmt::Call(_) => counts.direct_calls += 1,
                Stmt::CallIndirect(_) => counts.indirect_calls += 1,
                Stmt::Svc(_) => counts.svc_sites += 1,
                Stmt::Jump(t) | Stmt::JumpIf(_, t) if !insns.contains_key(t) => {
                    counts.external_tails += 1
                }
                Stmt::JumpIndirect(_) => counts.indirect_tails += 1,
                Stmt::Return(_) if insn.word != 0xd65f03c0 => counts.indirect_tails += 1,
                _ => {}
            }
        }
        if matches!(
            insn.control(),
            Control::Fallthrough | Control::Call(_) | Control::CallIndirect
        ) && !insns.contains_key(&(insn.addr + 4))
        {
            counts.external_tails += 1;
        }
    }
    counts
}
