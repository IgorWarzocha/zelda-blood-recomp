// Expression lowering adapted from Kirikae clif.rs @ 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../LICENSE-Kirikae.
use super::Procedure;
use super::a64::ir::{Control, Expr, Insn};
use super::control::Continuations;
use super::imports::{Patches, Runtime, Special};
use super::indirect_thunk::IndirectThunk;
use super::leaf::LeafCall;
use super::lower::Lowering;
use super::register_effects::{used_by, written_fields};
use super::registers::{Registers, packed_inputs, tls_offset, vector_offset};
use super::routes::BoundRoutes;
use super::writeback::{self, CpuFields};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, Value, types};
use cranelift_frontend::{FunctionBuilder, Switch};
use std::{collections::BTreeMap, mem::offset_of};

pub(super) type Temps = [Option<Value>; 256];
pub(super) struct Emitter<'a, 'b> {
    pub b: &'a mut FunctionBuilder<'b>,
    pub cpu: Value,
    pub context: Value,
    pub suspended: Option<ir::StackSlot>,
    pub(super) fp_slow_slot: Option<ir::StackSlot>,
    pub(super) registers: Registers,
    pub(super) cmp: [cranelift_frontend::Variable; 3],
    pub(super) cmp_kind: Option<super::compare::Kind>,
}

pub(super) fn function(
    b: &mut FunctionBuilder<'_>,
    insns: &BTreeMap<u64, Insn>,
    continuations: &Continuations,
    special: Option<Special>,
    runtime: Option<Runtime>,
    patches: &BTreeMap<u64, Vec<Insn>>,
    patch_abi: Option<Patches>,
    dispatch: ir::FuncRef,
    svc: ir::FuncRef,
    leaf_admit: ir::FuncRef,
    leaves: &BTreeMap<u64, LeafCall>,
    thunks: &BTreeMap<u64, IndirectThunk>,
    bound: Option<&BoundRoutes>,
    capture: Option<&super::slice::Capture>,
    procedure: Option<&Procedure>,
) {
    let head = b.create_block();
    b.append_block_params_for_function_params(head);
    b.switch_to_block(head);
    let cpu = b.block_params(head)[0];
    let context = b.block_params(head)[1];
    let variants = || insns.values().chain(patches.values().flatten());
    let mut fields = used_by(variants());
    let projection_fields = continuations.projection.as_ref().map(projection_fields);
    if let Some((reads, writes)) = projection_fields {
        fields.extend(reads);
        fields.extend(writes);
    }
    let registers = Registers::from_fields(b, cpu, fields, packed_inputs(variants()));
    let special_control = continuations.has_special();
    let indirect_dirty: CpuFields = if special_control {
        variants()
            .flat_map(|i| &i.stmts)
            .flat_map(written_fields)
            .chain(
                leaves
                    .values()
                    .flat_map(|callee| callee.fields.written.iter()),
            )
            .chain(projection_fields.into_iter().flat_map(|(_, writes)| writes))
            .collect()
    } else {
        CpuFields::default()
    };
    let incoming = (!special_control).then(|| writeback::incoming(insns, leaves, procedure));
    // A guarded seam can observe dirty registers outside ordinary call
    // liveness. Keep the complete reacquisition after real calls here.
    let reload = incoming
        .as_ref()
        .filter(|_| procedure.is_none())
        .map(|dirty| super::reload::after_calls(insns, leaves, dirty));
    let entries = procedure.map_or(&[][..], Procedure::entries);
    let compares = (!special_control).then(|| super::compare::incoming(insns, entries));
    let incoming = |pc: u64| match &incoming {
        Some(states) => &states[&pc],
        None => &indirect_dirty,
    };
    let cmp = std::array::from_fn(|_| b.declare_var(types::I64));
    let blocks: BTreeMap<_, _> = insns.keys().map(|pc| (*pc, b.create_block())).collect();
    let resume = b.block_params(head).get(2).copied();
    let mut e = Emitter {
        b,
        cpu,
        context,
        suspended: None,
        fp_slow_slot: None,
        registers,
        cmp,
        cmp_kind: None,
    };
    let phase = continuations.projection.as_ref().map(|_| {
        let variable = e.b.declare_var(types::I64);
        let zero = e.iconst(0);
        e.b.def_var(variable, zero);
        variable
    });
    let entire_entry = continuations.entire_entry().then(|| {
        let initial_pc = e.iconst(*insns.first_key_value().unwrap().0);
        e.store_cpu(offset_of!(cpu::Cpu, pc), initial_pc);
        let jump = e.b.create_block();
        let address = e.b.append_block_param(jump, types::I64);
        (jump, address)
    });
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
    let initial = blocks[insns.first_key_value().unwrap().0];
    let guarded: BTreeMap<_, _> = procedure
        .into_iter()
        .flat_map(Procedure::seam_targets)
        .map(|pc| (pc, e.b.create_block()))
        .collect();
    let route = |source, target| {
        if procedure.is_some_and(|p| p.is_seam(source, target)) {
            guarded[&target]
        } else {
            edges[&target]
        }
    };
    if let Some(procedure) = procedure {
        procedure.enter(&mut e, resume.unwrap(), &blocks);
    } else if let Some(resume) = resume {
        let invalid = e.b.create_block();
        let mut select = Switch::new();
        select.set_entry(0, initial);
        for pc in continuations.resume_sites(insns) {
            select.set_entry(u128::from(pc), edges[&pc]);
        }
        select.emit(e.b, resume, invalid);
        e.b.switch_to_block(invalid);
        e.b.ins().trap(user_trap());
    } else {
        e.b.ins().jump(initial, &[]);
    }
    let lowering = Lowering {
        continuations,
        special: special.as_ref(),
        runtime: runtime.as_ref(),
        dispatch,
        svc,
        leaf_admit,
        leaves,
        thunks,
        bound,
        blocks: &blocks,
        route: &route,
        procedure,
        entire_entry,
        reload: reload.as_ref(),
    };
    for (pc, insn) in insns {
        e.b.switch_to_block(blocks[pc]);
        e.b.set_srcloc(ir::SourceLoc::new(
            (*pc - insns.first_key_value().unwrap().0) as u32,
        ));
        e.cmp_kind = compares
            .as_ref()
            .and_then(|states| states.get(pc))
            .copied()
            .flatten();
        if let Some(replacements) = patches.get(pc) {
            let on = e.b.create_block();
            let off = e.b.create_block();
            let join = e.b.create_block();
            e.patch_branch(
                patch_abi.as_ref().unwrap(),
                continuations.patches[pc].switch,
                on,
                off,
            );
            e.b.switch_to_block(on);
            for replacement in replacements {
                lowering.lower(&mut e, replacement, incoming(*pc));
            }
            e.b.ins().jump(join, &[]);
            e.b.switch_to_block(off);
            lowering.lower(&mut e, insn, incoming(*pc));
            e.b.ins().jump(join, &[]);
            e.b.switch_to_block(join);
        } else {
            let capture = capture.filter(|capture| capture.pc == *pc);
            let before = capture.map(|capture| capture.snapshot(&mut e));
            lowering.lower(&mut e, insn, incoming(*pc));
            if let Some((capture, before)) = capture.zip(before) {
                capture.record(&mut e, before);
            }
        }
        if let Some(projection) = continuations.projection.as_ref().filter(|p| p.pc == *pc) {
            e.project(projection, patch_abi.as_ref().unwrap(), phase.unwrap());
        }
        if continuations.setjmp_target(*pc).is_none()
            && matches!(
                insn.control(),
                super::a64::ir::Control::Fallthrough
                    | super::a64::ir::Control::Call(_)
                    | super::a64::ir::Control::CallIndirect
            )
        {
            e.b.ins().jump(route(*pc, pc + 4), &[]);
        }
    }
    e.b.set_srcloc(ir::SourceLoc::default());
    // A target can occur in both the BL map and an exit edge. Setjmp's
    // continuation trampoline only consumes action codes, never a GuestFn.
    let tail_bindings = bound.filter(|_| resume.is_none() || procedure.is_some());
    for (target, block) in guarded {
        e.b.switch_to_block(block);
        e.guarded_continuation(
            target,
            blocks[&target],
            incoming(target),
            leaf_admit,
            tail_bindings,
        );
    }
    for (target, block) in edges {
        if !blocks.contains_key(&target) {
            e.b.switch_to_block(block);
            let value = e.iconst(target);
            e.tail_exit(
                value,
                incoming(target),
                tail_bindings.and_then(|r| r.entries.get(&target).copied()),
            );
        }
    }
    if let Some((block, address)) = entire_entry {
        e.b.switch_to_block(block);
        e.indirect(address, blocks, &indirect_dirty, None);
    }
}

fn projection_fields(p: &super::Projection) -> ([usize; 4], [usize; 2]) {
    (
        [p.manager, p.index, p.view, p.kind].map(|r| offset_of!(cpu::Cpu, x) + r as usize * 8),
        [
            vector_offset(p.vector, true),
            vector_offset(p.vector + 1, true),
        ],
    )
}

pub(super) fn user_trap() -> ir::TrapCode {
    ir::TrapCode::user(1).expect("nonzero user trap")
}

pub(super) fn int_type(bytes: u8) -> ir::Type {
    match bytes {
        1 => types::I8,
        2 => types::I16,
        4 => types::I32,
        8 => types::I64,
        _ => unreachable!(),
    }
}
impl Emitter<'_, '_> {
    fn patch_branch(&mut self, patch: &Patches, switch: u32, on: ir::Block, off: ir::Block) {
        let symbols = self.b.ins().symbol_value(types::I64, patch.switches);
        let index = self.iconst(u64::from(switch));
        let ptr = self.b.ins().iadd(symbols, index);
        let enabled = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), ptr, 0);
        self.b.ins().brif(enabled, on, &[], off, &[]);
    }

    fn project(
        &mut self,
        p: &super::Projection,
        patch: &Patches,
        phase: cranelift_frontend::Variable,
    ) {
        use ir::condcodes::IntCC;
        let active = self.b.create_block();
        let capture = self.b.create_block();
        let check = self.b.create_block();
        let apply = self.b.create_block();
        let done = self.b.create_block();
        self.patch_branch(patch, p.switch, active, done);
        self.b.switch_to_block(active);
        let ([manager, index, view, kind], [first, second]) = projection_fields(p);
        let ordinal = self.load_cpu(index);
        let initial = self.b.ins().icmp_imm_u(IntCC::Equal, ordinal, 0);
        self.b.ins().brif(initial, capture, &[], check, &[]);
        self.b.switch_to_block(capture);
        let layout = self.b.create_sized_stack_slot(ir::StackSlotData::new(
            ir::StackSlotKind::ExplicitSlot,
            16,
            1,
        ));
        for (i, field) in p.layout.into_iter().enumerate() {
            let value = self.b.ins().iconst(types::I16, i64::from(field));
            self.b
                .ins()
                .stack_store(types::I64, value, layout, i as i32 * 2);
        }
        let ptr = self.b.ins().stack_addr(types::I64, layout, 0);
        let args = [
            self.load_cpu(manager),
            self.load_cpu(view),
            self.load_cpu(kind),
            ptr,
        ];
        let call = self.b.ins().call(patch.project.unwrap(), &args);
        let result = self.b.inst_results(call)[0];
        self.b.def_var(phase, result);
        self.b.ins().jump(check, &[]);
        self.b.switch_to_block(check);
        let value = self.b.use_var(phase);
        let ready = self.b.ins().icmp_imm_u(IntCC::NotEqual, value, 0);
        let allowed = self.b.ins().icmp_imm_u(IntCC::UnsignedLessThan, ordinal, 2);
        let qualified = self.b.ins().band(ready, allowed);
        self.b.ins().brif(qualified, apply, &[], done, &[]);
        self.b.switch_to_block(apply);
        let low = self.b.ins().band_imm_u(value, i64::from(u32::MAX));
        let high = self.b.ins().ushr_imm_u(value, 32);
        for (offset, lane) in [(first, low), (second, high)] {
            let old = self.load_cpu(offset);
            let kept = self.b.ins().band_imm_u(old, !i64::from(u32::MAX));
            let new = self.b.ins().bor(kept, lane);
            self.store_cpu(offset, new);
        }
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
    }

    pub(super) fn spin(&mut self, target: u64, f: ir::FuncRef, dirty: &CpuFields) {
        self.registers.flush(self.b, self.cpu, dirty);
        let head = self.iconst(target);
        self.b.ins().call(f, &[self.cpu, head]);
        self.registers.reload(self.b, self.cpu);
    }

    pub(super) fn indirect(
        &mut self,
        target: Value,
        cases: impl IntoIterator<Item = (u64, ir::Block)>,
        dirty: &CpuFields,
        local_fallback: Option<ir::Block>,
    ) {
        let external = self.b.create_block();
        let mut select = Switch::new();
        for (pc, block) in cases {
            select.set_entry(u128::from(pc), block);
        }
        select.emit(self.b, target, external);
        self.b.switch_to_block(external);
        if let Some(local) = local_fallback {
            self.store_cpu(offset_of!(cpu::Cpu, pc), target);
            self.b.ins().jump(local, &[target.into()]);
        } else {
            self.tail_exit(target, dirty, None);
        }
    }

    pub(super) fn tail_exit(
        &mut self,
        target: Value,
        dirty: &CpuFields,
        bound: Option<ir::FuncRef>,
    ) {
        self.registers.flush(self.b, self.cpu, dirty);
        self.store_cpu(offset_of!(cpu::Cpu, pc), target);
        let tail = match bound {
            Some(entry) => self.b.ins().func_addr(types::I64, entry),
            None => self.action(1),
        };
        self.b.ins().return_(&[tail]);
    }

    pub(super) fn action(&mut self, code: i64) -> Value {
        let ty = self.b.func.signature.returns[0].value_type;
        self.b.ins().iconst(ty, code)
    }
    pub(super) fn iconst(&mut self, v: u64) -> Value {
        self.b.ins().iconst(types::I64, v as i64)
    }
    pub(super) fn load_cpu(&mut self, off: usize) -> Value {
        self.registers.read(self.b, off)
    }
    pub(super) fn store_cpu(&mut self, off: usize, v: Value) {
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
            Expr::AtomicRmw {
                size,
                op,
                addr,
                value,
            } => {
                let addr = self.expr(addr, t);
                let value = self.expr(value, t);
                let value = if *size == 8 {
                    value
                } else {
                    self.b.ins().ireduce(int_type(*size), value)
                };
                let old =
                    self.b
                        .ins()
                        .atomic_rmw(int_type(*size), MemFlagsData::new(), *op, addr, value);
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
