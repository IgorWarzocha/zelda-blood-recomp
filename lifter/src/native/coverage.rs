//! Static instruction-site inventory, never a claim of runtime execution.
use super::a64::ir::{Control, Expr, Insn, Stmt, SysReg};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default)]
pub struct RegionCoverage {
    pub instructions: usize,
    pub direct_calls: usize,
    pub direct_leaf_calls: usize,
    pub direct_summary_calls: usize,
    pub direct_public_calls: usize,
    pub direct_thunk_calls: usize,
    pub indirect_calls: usize,
    pub svc_sites: usize,
    pub external_tails: usize,
    pub indirect_tails: usize,
    pub atomic_loads: usize,
    pub atomic_stores: usize,
    pub atomic_cas: usize,
    pub tls_reads: usize,
    pub tls_writes: usize,
    pub fp_scalar_alu: usize,
    pub fp_vector_alu: usize,
    pub fixed_vector_shuffles: usize,
    pub vector_integer_alu: usize,
    pub general_cpu_callouts: usize,
}

impl RegionCoverage {
    pub fn add(&mut self, other: Self) {
        self.instructions += other.instructions;
        self.direct_calls += other.direct_calls;
        self.direct_leaf_calls += other.direct_leaf_calls;
        self.direct_summary_calls += other.direct_summary_calls;
        self.direct_public_calls += other.direct_public_calls;
        self.direct_thunk_calls += other.direct_thunk_calls;
        self.indirect_calls += other.indirect_calls;
        self.svc_sites += other.svc_sites;
        self.external_tails += other.external_tails;
        self.indirect_tails += other.indirect_tails;
        self.atomic_loads += other.atomic_loads;
        self.atomic_stores += other.atomic_stores;
        self.atomic_cas += other.atomic_cas;
        self.tls_reads += other.tls_reads;
        self.tls_writes += other.tls_writes;
        self.fp_scalar_alu += other.fp_scalar_alu;
        self.fp_vector_alu += other.fp_vector_alu;
        self.fixed_vector_shuffles += other.fixed_vector_shuffles;
        self.vector_integer_alu += other.vector_integer_alu;
        self.general_cpu_callouts += other.general_cpu_callouts;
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
                Stmt::Let(_, Expr::AtomicLoad { .. }) => counts.atomic_loads += 1,
                Stmt::Let(_, Expr::AtomicCas { .. }) => counts.atomic_cas += 1,
                Stmt::AtomicStore { .. } => counts.atomic_stores += 1,
                Stmt::SetReg(_, Expr::SysReg(SysReg::TpidrEl0 | SysReg::TpidrroEl0)) => {
                    counts.tls_reads += 1;
                }
                Stmt::SetSysReg(SysReg::TpidrEl0, _) => counts.tls_writes += 1,
                Stmt::FpCompare(_) => counts.fp_scalar_alu += 1,
                Stmt::FpToInt(plan) if plan.count == 1 => counts.fp_scalar_alu += 1,
                Stmt::FpToInt(_) => counts.fp_vector_alu += 1,
                Stmt::FpFromInt(plan) if plan.lanes == 1 => counts.fp_scalar_alu += 1,
                Stmt::FpFromInt(_) => counts.fp_vector_alu += 1,
                Stmt::Fp(plan) if plan.lanes == 1 => counts.fp_scalar_alu += 1,
                Stmt::Fp(_) => counts.fp_vector_alu += 1,
                Stmt::VectorShuffle { .. } => counts.fixed_vector_shuffles += 1,
                Stmt::VectorInt(_) | Stmt::VectorTable { .. } => counts.vector_integer_alu += 1,
                Stmt::CpuOp(_) => counts.general_cpu_callouts += 1,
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
