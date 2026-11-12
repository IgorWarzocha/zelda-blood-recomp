// Expression lowering adapted from Kirikae clif.rs @ 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../LICENSE-Kirikae.
use super::a64::ir::{Expr, Insn, Stmt};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, Value, types};
use cranelift_frontend::FunctionBuilder;
use std::{collections::BTreeMap, mem::offset_of};

pub(super) type Temps = [Option<Value>; 256];
pub(super) struct Emitter<'a, 'b> {
    pub b: &'a mut FunctionBuilder<'b>,
    pub cpu: Value,
}

pub(super) fn function(b: &mut FunctionBuilder<'_>, insns: &BTreeMap<u64, Insn>) {
    let head = b.create_block();
    b.append_block_params_for_function_params(head);
    b.switch_to_block(head);
    let cpu = b.block_params(head)[0];
    let blocks: BTreeMap<_, _> = insns.keys().map(|pc| (*pc, b.create_block())).collect();
    b.ins()
        .jump(blocks[insns.first_key_value().unwrap().0], &[]);
    let mut e = Emitter { b, cpu };
    for (pc, insn) in insns {
        e.b.switch_to_block(blocks[pc]);
        let mut temps = [None; 256];
        for stmt in &insn.stmts {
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
                    e.store_cpu(offset_of!(cpu::Cpu, nzcv), v);
                }
                Stmt::SetV { reg, hi, value } => {
                    let v = e.expr(value, &temps);
                    e.store_cpu(vector_offset(*reg, *hi), v);
                }
                Stmt::Store { size, addr, value } => {
                    let p = e.expr(addr, &temps);
                    let v = e.expr(value, &temps);
                    let v = if *size == 8 {
                        v
                    } else {
                        e.b.ins().ireduce(int_type(*size), v)
                    };
                    e.b.ins().store(MemFlagsData::new(), v, p, 0);
                }
                Stmt::Jump(target) => {
                    e.b.ins().jump(blocks[target], &[]);
                }
                Stmt::JumpIf(cond, target) => {
                    let c = e.expr(cond, &temps);
                    e.b.ins()
                        .brif(c, blocks[target], &[], blocks[&(pc + 4)], &[]);
                }
                Stmt::Return(_) => {
                    e.b.ins().return_(&[]);
                }
                _ => unreachable!("validated closed leaf"),
            }
        }
        if matches!(insn.control(), super::a64::ir::Control::Fallthrough) {
            e.b.ins().jump(blocks[&(pc + 4)], &[]);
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
fn vector_offset(reg: u8, hi: bool) -> usize {
    offset_of!(cpu::Cpu, v) + reg as usize * 16 + usize::from(hi) * 8
}

impl Emitter<'_, '_> {
    pub(super) fn iconst(&mut self, v: u64) -> Value {
        self.b.ins().iconst(types::I64, v as i64)
    }
    fn load_cpu(&mut self, off: usize) -> Value {
        self.b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), self.cpu, off as i32)
    }
    fn store_cpu(&mut self, off: usize, v: Value) {
        self.b
            .ins()
            .store(MemFlagsData::trusted(), v, self.cpu, off as i32);
    }
    pub(super) fn expr(&mut self, expr: &Expr, t: &Temps) -> Value {
        match expr {
            Expr::Const(v) => self.iconst(*v),
            Expr::Reg(n) => self.load_cpu(offset_of!(cpu::Cpu, x) + *n as usize * 8),
            Expr::Sp => self.load_cpu(offset_of!(cpu::Cpu, sp)),
            Expr::Nzcv => self.load_cpu(offset_of!(cpu::Cpu, nzcv)),
            Expr::Tmp(n) => t[*n as usize].expect("lifter temporary defined before use"),
            Expr::V { reg, hi } => self.load_cpu(vector_offset(*reg, *hi)),
            Expr::Load { size, addr } => {
                let p = self.expr(addr, t);
                let v = self
                    .b
                    .ins()
                    .load(int_type(*size), MemFlagsData::new(), p, 0);
                if *size == 8 {
                    v
                } else {
                    self.b.ins().uextend(types::I64, v)
                }
            }
            Expr::Op(op, args) => self.op(*op, args, t),
            _ => unreachable!("validated expression"),
        }
    }
}
