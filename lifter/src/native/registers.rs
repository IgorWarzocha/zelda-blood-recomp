// SSA register caching adapted from Kirikae clif.rs @
// 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../LICENSE-Kirikae.
use super::a64::ir::{Expr, Insn, Stmt, SysReg};
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Value, types};
use cranelift_frontend::{FunctionBuilder, Variable};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem::offset_of,
};

pub(super) struct Registers {
    vars: BTreeMap<usize, Variable>,
}

impl Registers {
    pub fn field_count(&self) -> usize {
        self.vars.len()
    }

    pub fn from_fields(b: &mut FunctionBuilder<'_>, cpu: Value, used: BTreeSet<usize>) -> Self {
        let vars = used
            .into_iter()
            .map(|off| (off, b.declare_var(types::I64)))
            .collect();
        let cache = Self { vars };
        cache.reload(b, cpu);
        cache
    }

    pub fn read(&self, b: &mut FunctionBuilder<'_>, off: usize) -> Value {
        b.use_var(self.vars[&off])
    }

    pub fn write(&self, b: &mut FunctionBuilder<'_>, off: usize, value: Value) -> bool {
        if let Some(var) = self.vars.get(&off) {
            b.def_var(*var, value);
            true
        } else {
            false
        }
    }

    pub fn flush(&self, b: &mut FunctionBuilder<'_>, cpu: Value, dirty: &BTreeSet<usize>) {
        for off in dirty {
            let value = b.use_var(self.vars[off]);
            b.ins()
                .store(MemFlagsData::trusted(), value, cpu, *off as i32);
        }
    }

    pub fn reload(&self, b: &mut FunctionBuilder<'_>, cpu: Value) {
        // A callback or guest callee can change any register. Do not introduce
        // AAPCS64 trust at this shared continuation boundary.
        for (off, var) in &self.vars {
            let value = b
                .ins()
                .load(types::I64, MemFlagsData::trusted(), cpu, *off as i32);
            b.def_var(*var, value);
        }
    }

    pub fn reload_fields(&self, b: &mut FunctionBuilder<'_>, cpu: Value, fields: &BTreeSet<usize>) {
        for off in fields {
            if let Some(var) = self.vars.get(off) {
                let value = b
                    .ins()
                    .load(types::I64, MemFlagsData::trusted(), cpu, *off as i32);
                b.def_var(*var, value);
            }
        }
    }
}

pub(super) fn used_fields(insns: &BTreeMap<u64, Insn>) -> BTreeSet<usize> {
    used_by(insns.values())
}

pub(super) fn used_by<'a>(insns: impl IntoIterator<Item = &'a Insn>) -> BTreeSet<usize> {
    let mut used = BTreeSet::new();
    for insn in insns {
        for stmt in &insn.stmts {
            if let Some(off) = written_field(stmt) {
                used.insert(off);
            }
            match stmt {
                Stmt::Let(_, e)
                | Stmt::SetReg(_, e)
                | Stmt::SetSp(e)
                | Stmt::SetNzcv(e)
                | Stmt::SetSysReg(_, e)
                | Stmt::SetV { value: e, .. }
                | Stmt::JumpIf(e, _)
                | Stmt::JumpIndirect(e)
                | Stmt::CallIndirect(e)
                | Stmt::Return(e) => reads(e, &mut used),
                Stmt::Store { addr, value, .. } | Stmt::AtomicStore { addr, value, .. } => {
                    reads(addr, &mut used);
                    reads(value, &mut used);
                }
                Stmt::Service { args, .. } => args.iter().for_each(|e| reads(e, &mut used)),
                Stmt::ZeroPair(addr) => reads(addr, &mut used),
                Stmt::Fp(plan) => {
                    used.insert(tls_offset(SysReg::Fpcr));
                    for lane in plan.operands.iter().flatten().flatten() {
                        used.insert(vector_offset(
                            lane.reg,
                            lane.index >= if plan.wide { 1 } else { 2 },
                        ));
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
        }
    }
    used
}

pub(super) fn written_field(stmt: &Stmt) -> Option<usize> {
    match stmt {
        Stmt::SetReg(n, _) => Some(offset_of!(cpu::Cpu, x) + *n as usize * 8),
        Stmt::SetSp(_) => Some(offset_of!(cpu::Cpu, sp)),
        Stmt::SetNzcv(_) => Some(offset_of!(cpu::Cpu, nzcv)),
        Stmt::SetSysReg(reg, _) => Some(tls_offset(*reg)),
        Stmt::SetV { reg, hi, .. } => Some(vector_offset(*reg, *hi)),
        _ => None,
    }
}

pub(super) fn vector_offset(reg: u8, hi: bool) -> usize {
    offset_of!(cpu::Cpu, v) + reg as usize * 16 + usize::from(hi) * 8
}

pub(super) fn tls_offset(reg: SysReg) -> usize {
    match reg {
        SysReg::TpidrEl0 => offset_of!(cpu::Cpu, tpidr),
        SysReg::TpidrroEl0 => offset_of!(cpu::Cpu, tpidrro),
        SysReg::Fpcr => offset_of!(cpu::Cpu, fpcr),
        SysReg::Fpsr => offset_of!(cpu::Cpu, fpsr),
        _ => unreachable!("validated private CPU register"),
    }
}

fn reads(e: &Expr, used: &mut BTreeSet<usize>) {
    match e {
        Expr::Reg(n) => {
            used.insert(offset_of!(cpu::Cpu, x) + *n as usize * 8);
        }
        Expr::Sp => {
            used.insert(offset_of!(cpu::Cpu, sp));
        }
        Expr::Nzcv => {
            used.insert(offset_of!(cpu::Cpu, nzcv));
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
