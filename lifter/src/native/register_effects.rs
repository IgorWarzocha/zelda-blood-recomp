//! Semantic register effects for native storage and boundary analyses.
use super::{
    a64::{
        fp_status::Destination,
        ir::{Expr, Insn, Stmt, SysReg},
    },
    registers::{tls_offset, vector_offset},
    writeback::CpuFields,
};
use std::mem::offset_of;

pub(super) fn used_by<'a>(insns: impl IntoIterator<Item = &'a Insn>) -> CpuFields {
    let mut used = CpuFields::default();
    for stmt in insns.into_iter().flat_map(|insn| &insn.stmts) {
        used.extend(written_fields(stmt));
        used.union(read_fields(stmt));
    }
    used
}

pub(super) fn read_fields(stmt: &Stmt) -> CpuFields {
    let mut used = CpuFields::default();
    match stmt {
        Stmt::Let(_, e)
        | Stmt::SetReg(_, e)
        | Stmt::SetSp(e)
        | Stmt::SetNzcv(e)
        | Stmt::SetSysReg(_, e)
        | Stmt::SetVHalf { value: e, .. }
        | Stmt::JumpIf(e, _)
        | Stmt::JumpIndirect(e)
        | Stmt::CallIndirect(e)
        | Stmt::Return(e) => reads(e, &mut used),
        Stmt::SetV { lo, hi, .. } => {
            reads(lo, &mut used);
            reads(hi, &mut used);
        }
        Stmt::Store { addr, value, .. } | Stmt::AtomicStore { addr, value, .. } => {
            reads(addr, &mut used);
            reads(value, &mut used);
        }
        Stmt::Service { args, .. } => args.iter().for_each(|e| reads(e, &mut used)),
        Stmt::FpCompare(plan) => {
            if plan.conditional.is_some() {
                used.insert(offset_of!(crate::cpu_abi::Cpu, nzcv));
            }
            used.insert(vector_offset(plan.n, false));
            if let Some(m) = plan.m {
                used.insert(vector_offset(m, false));
            }
        }
        Stmt::FpToInt(plan) => {
            used.insert(vector_offset(plan.source, false));
            if plan.uses_high() {
                used.insert(vector_offset(plan.source, true));
            }
        }
        Stmt::FpFromInt(plan) => {
            reads(&plan.source, &mut used);
            if let Expr::V { reg, .. } = plan.source
                && u16::from(plan.lanes) * if plan.source_wide { 64 } else { 32 } == 128
            {
                used.insert(vector_offset(reg, true));
            }
            if !plan.wide || plan.source_wide {
                used.insert(tls_offset(SysReg::Fpcr));
            }
        }
        Stmt::Fp(plan) => {
            used.insert(tls_offset(SysReg::Fpcr));
            for lane in plan.operands.iter().flatten().flatten() {
                used.insert(vector_offset(
                    lane.reg,
                    lane.index >= if plan.wide { 1 } else { 2 },
                ));
            }
        }
        Stmt::VectorLaneCopy {
            dst,
            d_index,
            src,
            s_index,
            size,
        } => {
            used.insert(vector_offset(*src, (u16::from(*s_index) << *size) >= 8));
            if *size < 3 {
                used.insert(vector_offset(*dst, (u16::from(*d_index) << *size) >= 8));
            }
        }
        Stmt::VectorMemory { plan, address } => {
            reads(address, &mut used);
            if !plan.load || matches!(plan.layout, super::a64::vector_memory::Layout::Lane { .. }) {
                used.extend(plan.fields().map(|(reg, hi)| vector_offset(reg, hi)));
            }
        }
        Stmt::VectorInt(plan) => {
            for input in [Some(plan.left), plan.right, plan.acc]
                .into_iter()
                .flatten()
            {
                let (start, end) = input.span(plan.count);
                if start < 64 {
                    used.insert(vector_offset(input.reg, false));
                }
                if end > 64 {
                    used.insert(vector_offset(input.reg, true));
                }
            }
        }
        Stmt::VectorTable {
            first,
            count,
            indices,
            keep,
            wide,
        } => {
            for reg in *first..(*first + *count) {
                used.extend([false, true].map(|hi| vector_offset(reg & 31, hi)));
            }
            for reg in std::iter::once(*indices).chain(*keep) {
                used.insert(vector_offset(reg, false));
                if *wide {
                    used.insert(vector_offset(reg, true));
                }
            }
        }
        Stmt::VectorShuffle { sources, wide, .. } => {
            for reg in sources {
                used.insert(vector_offset(*reg, false));
                if *wide {
                    used.insert(vector_offset(*reg, true));
                }
            }
        }
        _ => {}
    }
    used
}

pub(super) fn written_fields(stmt: &Stmt) -> impl Iterator<Item = usize> {
    let primary = match stmt {
        Stmt::SetReg(n, _) => Some(offset_of!(crate::cpu_abi::Cpu, x) + *n as usize * 8),
        Stmt::SetSp(_) => Some(offset_of!(crate::cpu_abi::Cpu, sp)),
        Stmt::SetNzcv(_) | Stmt::FpCompare(_) => Some(offset_of!(crate::cpu_abi::Cpu, nzcv)),
        Stmt::SetSysReg(reg, _) => Some(tls_offset(*reg)),
        Stmt::SetVHalf { reg, hi, .. } => Some(vector_offset(*reg, *hi)),
        Stmt::VectorLaneCopy {
            dst, d_index, size, ..
        } => Some(vector_offset(*dst, (u16::from(*d_index) << *size) >= 8)),
        Stmt::SetV { reg, .. } | Stmt::SetPackedV { reg, .. } => Some(vector_offset(*reg, true)),
        Stmt::FpToInt(plan) => match plan.destination {
            Destination::General(n) if n != 31 => {
                Some(offset_of!(crate::cpu_abi::Cpu, x) + usize::from(n) * 8)
            }
            Destination::Vector(n) => Some(vector_offset(n, true)),
            _ => None,
        },
        _ => None,
    };
    primary
        .into_iter()
        .chain(match stmt {
            Stmt::SetV { reg, .. } | Stmt::SetPackedV { reg, upper: false } => {
                Some(vector_offset(*reg, false))
            }
            Stmt::FpToInt(plan) => match plan.destination {
                Destination::Vector(n) => Some(vector_offset(n, false)),
                _ => None,
            },
            _ => None,
        })
        .chain(
            match stmt {
                Stmt::VectorMemory { plan, .. } if plan.load => Some(*plan),
                _ => None,
            }
            .into_iter()
            .flat_map(|plan| plan.fields().map(|(reg, hi)| vector_offset(reg, hi))),
        )
}

fn reads(e: &Expr, used: &mut CpuFields) {
    match e {
        Expr::Reg(n) => {
            used.insert(offset_of!(crate::cpu_abi::Cpu, x) + *n as usize * 8);
        }
        Expr::Sp => {
            used.insert(offset_of!(crate::cpu_abi::Cpu, sp));
        }
        Expr::Nzcv => {
            used.insert(offset_of!(crate::cpu_abi::Cpu, nzcv));
        }
        Expr::V { reg, hi } => {
            used.insert(vector_offset(*reg, *hi));
        }
        Expr::SysReg(reg) => {
            used.insert(tls_offset(*reg));
        }
        Expr::Op(_, args) => {
            for arg in args {
                reads(arg, used);
            }
        }
        Expr::Load { addr, .. } | Expr::AtomicLoad { addr, .. } => reads(addr, used),
        Expr::AtomicRmw { addr, value, .. } => {
            reads(addr, used);
            reads(value, used);
        }
        Expr::AtomicCas {
            addr,
            expected,
            value,
            ..
        } => {
            reads(addr, used);
            reads(expected, used);
            reads(value, used);
        }
        _ => {}
    }
}
