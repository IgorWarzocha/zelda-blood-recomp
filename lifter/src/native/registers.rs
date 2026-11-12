// SSA register caching adapted from Kirikae clif.rs @
// 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../LICENSE-Kirikae.
use super::a64::ir::{Expr, Insn, Stmt};
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Value, types};
use cranelift_frontend::{FunctionBuilder, Variable};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem::offset_of,
};

pub(super) struct Registers {
    vars: BTreeMap<usize, Variable>,
    written: BTreeSet<usize>,
}

impl Registers {
    pub fn new(b: &mut FunctionBuilder<'_>, cpu: Value, insns: &BTreeMap<u64, Insn>) -> Self {
        let mut used = BTreeSet::new();
        let mut written = BTreeSet::new();
        for insn in insns.values() {
            for stmt in &insn.stmts {
                let write = match stmt {
                    Stmt::SetReg(n, _) => Some(offset_of!(cpu::Cpu, x) + *n as usize * 8),
                    Stmt::SetSp(_) => Some(offset_of!(cpu::Cpu, sp)),
                    Stmt::SetNzcv(_) => Some(offset_of!(cpu::Cpu, nzcv)),
                    Stmt::SetV { reg, hi, .. } => Some(vector_offset(*reg, *hi)),
                    _ => None,
                };
                if let Some(off) = write {
                    used.insert(off);
                    written.insert(off);
                }
                match stmt {
                    Stmt::Let(_, e)
                    | Stmt::SetReg(_, e)
                    | Stmt::SetSp(e)
                    | Stmt::SetNzcv(e)
                    | Stmt::SetV { value: e, .. }
                    | Stmt::JumpIf(e, _)
                    | Stmt::JumpIndirect(e)
                    | Stmt::CallIndirect(e)
                    | Stmt::Return(e) => reads(e, &mut used),
                    Stmt::Store { addr, value, .. } => {
                        reads(addr, &mut used);
                        reads(value, &mut used);
                    }
                    _ => {}
                }
            }
        }
        let vars = used
            .into_iter()
            .map(|off| (off, b.declare_var(types::I64)))
            .collect();
        let cache = Self { vars, written };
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

    pub fn flush(&self, b: &mut FunctionBuilder<'_>, cpu: Value) {
        for off in &self.written {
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
}

pub(super) fn vector_offset(reg: u8, hi: bool) -> usize {
    offset_of!(cpu::Cpu, v) + reg as usize * 16 + usize::from(hi) * 8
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
        Expr::Op(_, args) => {
            for arg in args {
                reads(arg, used);
            }
        }
        Expr::Load { addr, .. } => reads(addr, used),
        _ => {}
    }
}
