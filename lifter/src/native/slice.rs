//! Diagnostic receipt for one reached, pure packed integer instruction.
use super::writeback::CpuFields;
use super::{
    NativeCompiler,
    a64::{
        ir::{Insn, Stmt},
        vector_int::Op,
    },
    emit::Emitter,
    registers::{Registers, vector_offset},
};
use cranelift_codegen::ir::{
    self, AbiParam, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind,
    condcodes::IntCC,
    types::{I32, I64, I64X2},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{DataDescription, Linkage, Module};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub struct SliceSite {
    pub entry: u64,
    pub pc: u64,
    pub word: u32,
}

#[derive(Clone, Copy)]
pub(super) struct Slice {
    site: SliceSite,
    source: u8,
    destination: u8,
}

impl Slice {
    pub(super) fn admit(site: SliceSite, insn: Option<&Insn>) -> Result<Self, String> {
        if let Some(insn) = insn
            && insn.word == site.word
            && let [
                Stmt::VectorInt(plan),
                Stmt::SetPackedV { reg, upper: false },
            ] = insn.stmts.as_slice()
            && matches!(
                plan.op,
                Op::Right {
                    round: true,
                    add: true,
                    ..
                }
            )
            && plan.left.span(plan.count) == (0, 128)
            && plan.right.is_none()
            && plan
                .acc
                .is_some_and(|a| a.reg == *reg && a.span(plan.count) == (0, 128))
        {
            return Ok(Self {
                site,
                source: plan.left.reg,
                destination: *reg,
            });
        }
        Err(format!(
            "{:#x}: not the expected full-register rounded shift-accumulate",
            site.pc
        ))
    }

    fn before(self, e: &mut Emitter<'_, '_>) -> [ir::Value; 2] {
        [
            e.vector_i64(self.source, true),
            e.vector_i64(self.destination, true),
        ]
    }
}

pub(super) struct Capture {
    pub pc: u64,
    slice: Slice,
    claimed: ir::GlobalValue,
    publish: ir::FuncRef,
}

impl Capture {
    pub(super) fn snapshot(&self, e: &mut Emitter<'_, '_>) -> [ir::Value; 2] {
        self.slice.before(e)
    }

    pub(super) fn record(&self, e: &mut Emitter<'_, '_>, [source, old]: [ir::Value; 2]) {
        let dst = e.vector_i64(self.slice.destination, true);
        let claimed = e.b.ins().symbol_value(I64, self.claimed);
        let zero = e.b.ins().iconst(I32, 0);
        let seen = e.b.ins().atomic_load(I32, MemFlagsData::trusted(), claimed);
        let unset = e.b.ins().icmp(IntCC::Equal, seen, zero);
        let take = e.b.create_block();
        let write = e.b.create_block();
        let done = e.b.create_block();
        e.b.set_cold_block(take);
        e.b.set_cold_block(write);
        e.b.ins().brif(unset, take, &[], done, &[]);
        e.b.switch_to_block(take);
        let one = e.b.ins().iconst(I32, 1);
        let old_flag =
            e.b.ins()
                .atomic_cas(MemFlagsData::trusted(), claimed, zero, one);
        let won = e.b.ins().icmp(IntCC::Equal, old_flag, zero);
        e.b.ins().brif(won, write, &[], done, &[]);
        e.b.switch_to_block(write);
        let slot =
            e.b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 80, 4));
        for (i, word) in [
            u64::from_le_bytes(*b"ZSRSRA\0\x01"),
            self.slice.site.entry,
            self.pc,
            u64::from(self.slice.site.word),
        ]
        .into_iter()
        .enumerate()
        {
            let value = e.iconst(word);
            e.b.ins().stack_store(I64, value, slot, i as i32 * 8);
        }
        let addr = e.b.ins().stack_addr(I64, slot, 0);
        for (i, bits) in [source, old, dst].into_iter().enumerate() {
            e.b.ins()
                .store(MemFlagsData::trusted(), bits, addr, 32 + i as i32 * 16);
        }
        e.b.ins().call(self.publish, &[addr]);
        e.b.ins().jump(done, &[]);
        e.b.switch_to_block(done);
    }
}

impl<M: Module> NativeCompiler<M> {
    pub fn capture_slice(&mut self, site: SliceSite) {
        self.capture = Some(site);
    }

    pub(super) fn define_capture(
        &mut self,
        entry: u64,
        insns: &BTreeMap<u64, Insn>,
        patched: bool,
    ) -> Result<Option<Capture>, String> {
        let Some(site) = self.capture.filter(|site| site.entry == entry) else {
            return Ok(None);
        };
        if patched {
            return Err("slice overlaps an executable patch".into());
        }
        let slice = Slice::admit(site, insns.get(&site.pc))?;
        let mut bytes = DataDescription::new();
        bytes.define_zeroinit(4);
        bytes.set_align(4);
        let data = self
            .module
            .declare_data("cg_slice_claimed", Linkage::Local, true, false)
            .map_err(|e| e.to_string())?;
        self.module
            .define_data(data, &bytes)
            .map_err(|e| e.to_string())?;
        let mut sig = self.module.make_signature();
        sig.params.push(AbiParam::new(I64));
        let hook = self
            .module
            .declare_function("cg_publish_slice_receipt", Linkage::Import, &sig)
            .map_err(|e| e.to_string())?;
        Ok(Some(Capture {
            pc: site.pc,
            slice,
            claimed: self.module.declare_data_in_func(data, &mut self.ctx.func),
            publish: self.module.declare_func_in_func(hook, &mut self.ctx.func),
        }))
    }

    /// Emit the same packed producer/commit into an isolated replay leaf. Its
    /// only inputs are the two live vector values recorded by the game.
    pub fn compile_slice(
        &mut self,
        space: &super::CodeSpace<'_>,
        site: SliceSite,
        end: u64,
        control: &super::Continuations,
    ) -> Result<(), String> {
        if control.patches.contains_key(&site.pc)
            || control.projection.as_ref().is_some_and(|p| p.pc == site.pc)
        {
            return Err("slice overlaps a runtime patch".into());
        }
        let insns = super::discover_continuations(space, site.entry, end, control)?;
        let insn = insns.get(&site.pc);
        let slice = Slice::admit(site, insn)?;
        let Some(Stmt::VectorInt(plan)) = insn.and_then(|i| i.stmts.first()) else {
            unreachable!()
        };
        let mut sig = self.module.make_signature();
        sig.params.extend([AbiParam::new(I64), AbiParam::new(I64)]);
        let id = self
            .module
            .declare_function("cg_replay_slice", Linkage::Export, &sig)
            .map_err(|e| e.to_string())?;
        self.ctx.func.signature = sig;
        let mut b = FunctionBuilder::new(&mut self.ctx.func, &mut self.frontend);
        let head = b.create_block();
        b.append_block_params_for_function_params(head);
        b.switch_to_block(head);
        let [input, output] = b.block_params(head).try_into().unwrap();
        let mut fields = CpuFields::default();
        let mut packed = CpuFields::default();
        for reg in [slice.source, slice.destination] {
            let lo = vector_offset(reg, false);
            fields.extend([lo, lo + 8]);
            packed.insert(lo);
        }
        let registers = Registers::from_values(&mut b, fields, packed);
        for (i, reg) in [slice.source, slice.destination].into_iter().enumerate() {
            let bits = b
                .ins()
                .load(I64X2, MemFlagsData::trusted(), input, i as i32 * 16);
            registers.write_vector(&mut b, reg, false, bits);
        }
        let cmp = std::array::from_fn(|_| b.declare_var(I64));
        let mut e = Emitter {
            b: &mut b,
            cpu: input,
            context: input,
            suspended: None,
            fp_slow_slot: None,
            registers,
            cmp,
            cmp_kind: None,
        };
        let bits = e.integer_vector(plan);
        e.registers
            .write_vector(e.b, slice.destination, false, bits);
        let bits = e.vector_i64(slice.destination, true);
        e.b.ins().store(MemFlagsData::trusted(), bits, output, 0);
        e.b.ins().return_(&[]);
        b.seal_all_blocks();
        b.finalize(self.module.target_config());
        self.module
            .define_function(id, &mut self.ctx)
            .map_err(|e| e.to_string())?;
        self.module.clear_context(&mut self.ctx);
        Ok(())
    }
}
