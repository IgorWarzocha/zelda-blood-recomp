use super::Procedure;
use super::a64::ir::{Insn, Service, Stmt, Trap};
use super::control::{Continuations, IndirectTargets};
use super::emit::{Emitter, int_type, user_trap};
use super::imports::{Runtime, Special};
use super::indirect_thunk::IndirectThunk;
use super::leaf::LeafCall;
use super::register_effects::written_fields;
use super::registers::{clear_upper, tls_offset, vector_offset};
use super::routes::BoundRoutes;
use super::writeback::CpuFields;
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, Value, types};
use std::{collections::BTreeMap, mem::offset_of};

pub(super) struct Lowering<'a> {
    pub continuations: &'a Continuations,
    pub special: Option<&'a Special>,
    pub runtime: Option<&'a Runtime>,
    pub dispatch: ir::FuncRef,
    pub svc: ir::FuncRef,
    pub leaf_admit: ir::FuncRef,
    pub leaves: &'a BTreeMap<u64, LeafCall>,
    pub thunks: &'a BTreeMap<u64, IndirectThunk>,
    pub bound: Option<&'a BoundRoutes>,
    pub blocks: &'a BTreeMap<u64, ir::Block>,
    pub route: &'a dyn Fn(u64, u64) -> ir::Block,
    pub procedure: Option<&'a Procedure>,
    pub reload: Option<&'a BTreeMap<u64, CpuFields>>,
    pub entire_entry: Option<(ir::Block, Value)>,
}

impl Lowering<'_> {
    pub fn lower(&self, e: &mut Emitter<'_, '_>, insn: &Insn, incoming: &CpuFields) {
        let Self {
            continuations,
            special,
            runtime,
            dispatch,
            svc,
            leaf_admit,
            leaves,
            thunks,
            bound,
            blocks,
            route,
            procedure,
            entire_entry,
            reload,
        } = *self;
        let pc = &insn.addr;
        let mut temps = [None; 256];
        let mut packed = None;
        let mut dirty = *incoming;
        let reload = reload.and_then(|m| m.get(pc)).copied();
        for (i, stmt) in insn.stmts.iter().enumerate() {
            let reload = if i + 1 == insn.stmts.len() {
                reload
            } else {
                None
            };
            dirty.extend(written_fields(stmt));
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
                    e.set_comparison_or_flags(expr, &temps);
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
                    if continuations.spin_target(*pc).is_some() {
                        e.spin(*target, special.as_ref().unwrap().spin, &dirty);
                    }
                    e.b.ins().jump(route(*pc, *target), &[]);
                }
                Stmt::JumpIf(cond, target) => {
                    let c = e.expr(cond, &temps);
                    if continuations.spin_target(*pc).is_some() {
                        let gate = e.b.create_block();
                        e.b.ins().brif(c, gate, &[], route(*pc, pc + 4), &[]);
                        e.b.switch_to_block(gate);
                        e.spin(*target, special.as_ref().unwrap().spin, &dirty);
                        e.b.ins().jump(route(*pc, *target), &[]);
                    } else {
                        e.b.ins()
                            .brif(c, route(*pc, *target), &[], route(*pc, pc + 4), &[]);
                    }
                }
                Stmt::Call(target) => {
                    let address = e.iconst(*target);
                    e.store_cpu(offset_of!(cpu::Cpu, pc), address);
                    if continuations.setjmp_target(*pc).is_some() {
                        e.registers.flush(e.b, e.cpu, &dirty);
                        let checkpoint = e.action(2);
                        e.b.ins().return_(&[checkpoint]);
                    } else {
                        let binding = bound
                            .and_then(|r| r.entries.get(target).map(|&entry| (r.gateway, entry)));
                        if let Some(leaf) = leaves.get(target) {
                            e.leaf_call(
                                address, leaf, leaf_admit, binding, dispatch, &mut dirty, reload,
                            );
                        } else {
                            // A closed caller cannot reach an unsummarized callee
                            // with an unpublished ancestor chain.
                            e.registers.flush(e.b, e.cpu, &dirty);
                            dirty.clear();
                            if let Some(thunk) = thunks.get(target) {
                                e.select_thunk_target(address, *thunk, leaf_admit);
                                // The thunk may replace Cpu.pc. Resolve that live
                                // target instead of invoking its original binding.
                                e.dispatch_call(dispatch, binding, address);
                            } else if let Some((gateway, entry)) = binding {
                                e.admitted_public_call(
                                    address, entry, gateway, leaf_admit, dispatch,
                                );
                            } else {
                                e.dispatch_call(dispatch, None, address);
                            }
                            e.registers.resume(e.b, e.cpu, reload);
                        }
                    }
                }
                Stmt::CallIndirect(target) => {
                    let target = e.expr(target, &temps);
                    e.store_cpu(offset_of!(cpu::Cpu, pc), target);
                    e.registers.flush(e.b, e.cpu, &dirty);
                    dirty.clear();
                    e.b.ins().call(dispatch, &[e.cpu]);
                    e.registers.resume(e.b, e.cpu, reload);
                }
                Stmt::Svc(imm) => {
                    let imm = e.b.ins().iconst(types::I32, i64::from(*imm));
                    let at = e.iconst(*pc);
                    e.registers.flush(e.b, e.cpu, &dirty);
                    dirty.clear();
                    e.b.ins().call(svc, &[e.cpu, imm, at]);
                    e.registers.resume(e.b, e.cpu, reload);
                }
                Stmt::CpuOp(op) => {
                    e.registers.flush(e.b, e.cpu, &dirty);
                    dirty.clear();
                    let id = e.b.ins().iconst(types::I32, *op as i64);
                    let word = e.b.ins().iconst(types::I32, i64::from(insn.word));
                    e.b.ins()
                        .call(runtime.as_ref().unwrap().cpu_op, &[e.cpu, id, word]);
                    e.registers.resume(e.b, e.cpu, reload);
                    e.cmp_kind = None;
                }
                Stmt::FpCompare(plan) => e.fp_set_flags(*plan, &temps),
                Stmt::FpToInt(plan) => e.fp_to_integer(*plan),
                Stmt::FpFromInt(plan) => {
                    packed = Some(e.fp_from_integer(plan, &temps, runtime.unwrap().fp_value));
                }
                Stmt::Fp(plan) => {
                    packed = Some(e.fp_arithmetic(plan, runtime.unwrap().fp_value));
                }
                Stmt::VectorLaneCopy {
                    dst,
                    d_index,
                    src,
                    s_index,
                    size,
                } => {
                    e.copy_vector_lane(*dst, *d_index, *src, *s_index, *size);
                }
                Stmt::VectorMemory { plan, address } => {
                    let base = e.expr(address, &temps);
                    e.vector_memory(*plan, base);
                }
                Stmt::VectorInt(plan) => {
                    packed = Some(e.integer_vector(plan));
                }
                Stmt::SetPackedV { reg, upper } => {
                    e.registers
                        .write_vector(e.b, *reg, *upper, packed.take().unwrap());
                }
                Stmt::VectorTable {
                    first,
                    count,
                    indices,
                    keep,
                    wide,
                } => {
                    packed = Some(e.vector_table(*first, *count, *indices, *keep, *wide));
                }
                Stmt::VectorShuffle {
                    sources,
                    mask,
                    wide,
                } => {
                    let [a, b] = sources.map(|reg| {
                        let value = e.vector_i64(reg, *wide);
                        e.little_bitcast(types::I8X16, value)
                    });
                    let flags = e.b.func.dfg.immediates.push(mask.as_slice().into());
                    let v = e.b.ins().shuffle(a, b, flags);
                    let v = e.little_bitcast(types::I64X2, v);
                    packed = Some(if *wide { v } else { clear_upper(e.b, v) });
                }
                Stmt::Service { kind, args, result } => {
                    let r = runtime.unwrap();
                    let f = match kind {
                        Service::Ticks => r.ticks,
                        Service::TickHz => r.tick_hz,
                        Service::Pacga => r.pacga,
                        Service::FpcrSync => r.fpcr_sync,
                    };
                    let args: Vec<_> = if *kind == Service::FpcrSync {
                        vec![e.cpu]
                    } else {
                        args.iter().map(|x| e.expr(x, &temps)).collect()
                    };
                    e.registers.flush(e.b, e.cpu, &dirty);
                    dirty.clear();
                    let call = e.b.ins().call(f, &args);
                    if let Some(temp) = result {
                        let value = e.b.inst_results(call)[0];
                        temps[*temp as usize] = Some(if *kind == Service::TickHz {
                            e.z64(value)
                        } else {
                            value
                        });
                    }
                    e.registers.reload(e.b, e.cpu);
                    e.cmp_kind = None;
                }
                Stmt::ZeroPair(address) => {
                    let address = e.expr(address, &temps);
                    e.zero_pair(runtime.unwrap().zero_pair, address, &dirty);
                    e.cmp_kind = None;
                }
                Stmt::Fence => {
                    e.b.ins().fence();
                }
                Stmt::ClearExclusive => {
                    let clear = e.iconst(!0);
                    e.store_cpu(offset_of!(cpu::Cpu, excl_addr), clear);
                }
                Stmt::Trap(kind) => {
                    e.registers.flush(e.b, e.cpu, &dirty);
                    let at = e.iconst(*pc);
                    let runtime = runtime.as_ref().unwrap();
                    match kind {
                        Trap::Undefined => {
                            e.b.ins().call(runtime.udf, &[e.cpu, at]);
                        }
                        Trap::Break(imm) => {
                            let imm = e.b.ins().iconst(types::I32, i64::from(*imm));
                            e.b.ins().call(runtime.brk, &[e.cpu, imm, at]);
                        }
                    }
                    e.b.ins().trap(user_trap());
                }
                Stmt::JumpIndirect(target) => {
                    let target = e.expr(target, &temps);
                    if continuations.is_longjmp(*pc) {
                        e.registers.flush(e.b, e.cpu, &dirty);
                        e.store_cpu(offset_of!(cpu::Cpu, pc), target);
                        e.b.ins().call(special.as_ref().unwrap().longjmp, &[e.cpu]);
                        e.b.ins().trap(user_trap());
                        continue;
                    }
                    match continuations.at(*pc) {
                        Some(IndirectTargets::Cases(cases)) => e.indirect(
                            target,
                            cases.iter().map(|pc| (*pc, blocks[pc])),
                            &dirty,
                            entire_entry.map(|(block, _)| block),
                        ),
                        Some(IndirectTargets::EntireEntry) => {
                            e.store_cpu(offset_of!(cpu::Cpu, pc), target);
                            e.b.ins().jump(entire_entry.unwrap().0, &[target.into()]);
                        }
                        None => {
                            let candidates =
                                procedure.map_or(&[][..], |p| p.indirect_candidates(*pc));
                            if candidates.is_empty() {
                                e.tail_exit(target, &dirty, None);
                            } else {
                                e.indirect(
                                    target,
                                    candidates
                                        .iter()
                                        .map(|&destination| (destination, route(*pc, destination))),
                                    &dirty,
                                    None,
                                );
                            }
                        }
                    }
                }
                Stmt::Return(target) => {
                    if matches!(insn.word, 0xd65f_03c0 | 0xd65f_0bff | 0xd65f_0fff) {
                        e.registers.flush(e.b, e.cpu, &dirty);
                        let normal = e.action(0);
                        e.b.ins().return_(&[normal]);
                    } else {
                        let target = e.expr(target, &temps);
                        e.tail_exit(target, &dirty, None);
                    }
                }
                _ => unreachable!("validated native region"),
            }
        }
    }
}

impl Emitter<'_, '_> {
    fn zero_pair(&mut self, hook: ir::FuncRef, address: Value, dirty: &CpuFields) {
        use ir::condcodes::IntCC;
        let callback = self.b.create_block();
        let stores = self.b.create_block();
        let done = self.b.create_block();
        let page = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            self.cpu,
            offset_of!(cpu::Cpu, gpu_operand_page) as i32,
        );
        let target = self.b.ins().ushr_imm_u(address, 12);
        let same = self.b.ins().icmp(IntCC::Equal, target, page);
        let set = self.b.ins().icmp_imm_u(IntCC::NotEqual, page, 0);
        let check = self.b.ins().band(same, set);
        self.b.ins().brif(check, callback, &[], stores, &[]);
        self.b.switch_to_block(callback);
        self.registers.flush(self.b, self.cpu, dirty);
        let call = self.b.ins().call(hook, &[self.cpu, address]);
        let done_by_hook = self.b.inst_results(call)[0];
        self.registers.reload(self.b, self.cpu);
        self.b.ins().brif(done_by_hook, done, &[], stores, &[]);
        self.b.switch_to_block(stores);
        let zero = self.iconst(0);
        self.b.ins().store(MemFlagsData::new(), zero, address, 0);
        self.b.ins().store(MemFlagsData::new(), zero, address, 8);
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
    }
}
