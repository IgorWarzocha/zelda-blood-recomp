// Expression lowering adapted from Kirikae clif.rs @ 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../LICENSE-Kirikae.
use super::a64::ir::{Control, Expr, Insn, Stmt};
use super::indirect_thunk::IndirectThunk;
use super::leaf::LeafCall;
use super::registers::{Registers, tls_offset, vector_offset, written_field};
use super::writeback::{self, Dirty};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, Value, types};
use cranelift_frontend::FunctionBuilder;
use std::{collections::BTreeMap, mem::offset_of};

pub(super) type Temps = [Option<Value>; 256];
pub(super) struct Emitter<'a, 'b> {
    pub b: &'a mut FunctionBuilder<'b>,
    pub cpu: Value,
    pub context: Value,
    pub suspended: Option<ir::StackSlot>,
    pub(super) registers: Registers,
    pub(super) cmp: [cranelift_frontend::Variable; 2],
    pub(super) cmp_narrow: Option<bool>,
}

pub(super) fn function(
    b: &mut FunctionBuilder<'_>,
    insns: &BTreeMap<u64, Insn>,
    dispatch: ir::FuncRef,
    svc: ir::FuncRef,
    leaf_admit: ir::FuncRef,
    leaves: &BTreeMap<u64, LeafCall>,
    thunks: &BTreeMap<u64, IndirectThunk>,
) {
    let head = b.create_block();
    b.append_block_params_for_function_params(head);
    b.switch_to_block(head);
    let cpu = b.block_params(head)[0];
    let context = b.block_params(head)[1];
    let registers = Registers::new(b, cpu, insns);
    let incoming = writeback::incoming(insns, leaves);
    let compares = super::compare::incoming(insns);
    let cmp = std::array::from_fn(|_| b.declare_var(types::I64));
    let blocks: BTreeMap<_, _> = insns.keys().map(|pc| (*pc, b.create_block())).collect();
    b.ins()
        .jump(blocks[insns.first_key_value().unwrap().0], &[]);
    let mut e = Emitter {
        b,
        cpu,
        context,
        suspended: None,
        registers,
        cmp,
        cmp_narrow: None,
    };
    let mut edges = blocks.clone();
    for insn in insns.values() {
        let targets = match insn.control() {
            Control::Jump(t) => vec![t],
            Control::JumpIf(t) => vec![t, insn.addr + 4],
            Control::Fallthrough | Control::Call(_) | Control::CallIndirect => vec![insn.addr + 4],
            _ => Vec::new(),
        };
        for target in targets {
            if !edges.contains_key(&target) {
                edges.insert(target, e.b.create_block());
            }
        }
    }
    for (pc, insn) in insns {
        e.b.switch_to_block(blocks[pc]);
        e.cmp_narrow = compares.get(pc).copied().flatten();
        let mut temps = [None; 256];
        let mut dirty = incoming[pc].clone();
        for stmt in &insn.stmts {
            if let Some(off) = written_field(stmt) {
                dirty.insert(off);
            }
            match stmt {
                Stmt::Let(n, expr) => temps[*n as usize] = Some(e.expr(expr, &temps)),
                Stmt::SetReg(n, expr) => {
                    let v = e.expr(expr, &temps);
                    e.store_cpu(offset_of!(cpu::Cpu, x) + *n as usize * 8, v);
                }
                Stmt::SetSp(expr) => {
                    let v = e.expr(expr, &temps);
                    e.store_cpu(offset_of!(cpu::Cpu, sp), v);
                }
                Stmt::SetNzcv(expr) => {
                    let v = e.expr(expr, &temps);
                    e.cmp_narrow = super::compare::definition(expr).map(|(width, a, b)| {
                        e.b.def_var(e.cmp[0], temps[a as usize].unwrap());
                        e.b.def_var(e.cmp[1], temps[b as usize].unwrap());
                        width
                    });
                    e.store_cpu(offset_of!(cpu::Cpu, nzcv), v);
                }
                Stmt::SetSysReg(reg, expr) => {
                    let v = e.expr(expr, &temps);
                    e.store_cpu(tls_offset(*reg), v);
                }
                Stmt::SetV { reg, hi, value } => {
                    let v = e.expr(value, &temps);
                    e.store_cpu(vector_offset(*reg, *hi), v);
                }
                Stmt::Store { size, addr, value } | Stmt::AtomicStore { size, addr, value } => {
                    let p = e.expr(addr, &temps);
                    let v = e.expr(value, &temps);
                    let v = if *size == 8 {
                        v
                    } else {
                        e.b.ins().ireduce(int_type(*size), v)
                    };
                    if matches!(stmt, Stmt::AtomicStore { .. }) {
                        // Cranelift's sequentially consistent atomic operation
                        // preserves STLR ordering, including a following LDAR.
                        e.b.ins().atomic_store(MemFlagsData::new(), v, p);
                    } else {
                        e.b.ins().store(MemFlagsData::new(), v, p, 0);
                    }
                }
                Stmt::Jump(target) => {
                    e.b.ins().jump(edges[target], &[]);
                }
                Stmt::JumpIf(cond, target) => {
                    let c = e.expr(cond, &temps);
                    e.b.ins().brif(c, edges[target], &[], edges[&(pc + 4)], &[]);
                }
                Stmt::Call(target) => {
                    let address = e.iconst(*target);
                    e.store_cpu(offset_of!(cpu::Cpu, pc), address);
                    if let Some(leaf) = leaves.get(target) {
                        e.leaf_call(address, leaf, leaf_admit, dispatch, &mut dirty);
                    } else {
                        // Callers of an indirect-tail thunk cannot have a
                        // closed-call summary, so they cannot hold ancestors.
                        e.registers.flush(e.b, e.cpu, &dirty);
                        dirty.clear();
                        if let Some(thunk) = thunks.get(target) {
                            e.select_thunk_target(address, *thunk, leaf_admit);
                        }
                        e.b.ins().call(dispatch, &[e.cpu]);
                        e.registers.reload(e.b, e.cpu);
                    }
                }
                Stmt::CallIndirect(target) => {
                    let target = e.expr(target, &temps);
                    e.store_cpu(offset_of!(cpu::Cpu, pc), target);
                    e.registers.flush(e.b, e.cpu, &dirty);
                    dirty.clear();
                    e.b.ins().call(dispatch, &[e.cpu]);
                    e.registers.reload(e.b, e.cpu);
                }
                Stmt::Svc(imm) => {
                    let imm = e.b.ins().iconst(types::I32, i64::from(*imm));
                    let at = e.iconst(*pc);
                    e.registers.flush(e.b, e.cpu, &dirty);
                    dirty.clear();
                    e.b.ins().call(svc, &[e.cpu, imm, at]);
                    e.registers.reload(e.b, e.cpu);
                }
                Stmt::JumpIndirect(target) => {
                    let target = e.expr(target, &temps);
                    e.tail_exit(target, &dirty);
                }
                Stmt::Return(target) => {
                    if matches!(insn.word, 0xd65f_03c0 | 0xd65f_0bff | 0xd65f_0fff) {
                        e.registers.flush(e.b, e.cpu, &dirty);
                        let normal = e.b.ins().iconst(types::I32, 0);
                        e.b.ins().return_(&[normal]);
                    } else {
                        let target = e.expr(target, &temps);
                        e.tail_exit(target, &dirty);
                    }
                }
                _ => unreachable!("validated native region"),
            }
        }
        if matches!(
            insn.control(),
            super::a64::ir::Control::Fallthrough
                | super::a64::ir::Control::Call(_)
                | super::a64::ir::Control::CallIndirect
        ) {
            e.b.ins().jump(edges[&(pc + 4)], &[]);
        }
    }
    for (target, block) in edges {
        if !blocks.contains_key(&target) {
            e.b.switch_to_block(block);
            let value = e.iconst(target);
            e.tail_exit(value, &incoming[&target]);
        }
    }
}

fn int_type(bytes: u8) -> ir::Type {
    match bytes {
        1 => types::I8,
        2 => types::I16,
        4 => types::I32,
        8 => types::I64,
        _ => unreachable!(),
    }
}
impl Emitter<'_, '_> {
    fn tail_exit(&mut self, target: Value, dirty: &Dirty) {
        self.registers.flush(self.b, self.cpu, dirty);
        self.store_cpu(offset_of!(cpu::Cpu, pc), target);
        let tail = self.b.ins().iconst(types::I32, 1);
        self.b.ins().return_(&[tail]);
    }
    pub(super) fn iconst(&mut self, v: u64) -> Value {
        self.b.ins().iconst(types::I64, v as i64)
    }
    fn load_cpu(&mut self, off: usize) -> Value {
        self.registers.read(self.b, off)
    }
    fn store_cpu(&mut self, off: usize, v: Value) {
        if !self.registers.write(self.b, off, v) {
            self.b
                .ins()
                .store(MemFlagsData::trusted(), v, self.cpu, off as i32);
        }
    }
    pub(super) fn expr(&mut self, expr: &Expr, t: &Temps) -> Value {
        match expr {
            Expr::Const(v) => self.iconst(*v),
            Expr::Reg(n) => self.load_cpu(offset_of!(cpu::Cpu, x) + *n as usize * 8),
            Expr::Sp => self.load_cpu(offset_of!(cpu::Cpu, sp)),
            Expr::Nzcv => self.load_cpu(offset_of!(cpu::Cpu, nzcv)),
            Expr::Tmp(n) => t[*n as usize].expect("lifter temporary defined before use"),
            Expr::V { reg, hi } => self.load_cpu(vector_offset(*reg, *hi)),
            Expr::SysReg(reg) => self.load_cpu(tls_offset(*reg)),
            Expr::Load { size, addr } | Expr::AtomicLoad { size, addr } => {
                let p = self.expr(addr, t);
                let v = if matches!(expr, Expr::AtomicLoad { .. }) {
                    self.b
                        .ins()
                        .atomic_load(int_type(*size), MemFlagsData::new(), p)
                } else {
                    self.b
                        .ins()
                        .load(int_type(*size), MemFlagsData::new(), p, 0)
                };
                if *size == 8 {
                    v
                } else {
                    self.b.ins().uextend(types::I64, v)
                }
            }
            Expr::AtomicCas {
                size,
                addr,
                expected,
                value,
            } => {
                let p = self.expr(addr, t);
                let expected = self.expr(expected, t);
                let value = self.expr(value, t);
                let (expected, value) = if *size == 8 {
                    (expected, value)
                } else {
                    (
                        self.b.ins().ireduce(int_type(*size), expected),
                        self.b.ins().ireduce(int_type(*size), value),
                    )
                };
                let old = self
                    .b
                    .ins()
                    .atomic_cas(MemFlagsData::new(), p, expected, value);
                if *size == 8 {
                    old
                } else {
                    self.b.ins().uextend(types::I64, old)
                }
            }
            Expr::Op(op, args) => self.op(*op, args, t),
        }
    }
}
