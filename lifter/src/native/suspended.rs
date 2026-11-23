//! Stack-owned unpublished ancestors of a summarized native call.
//!
//! A held field is outside the callee's entire transitive effect set, so no
//! descendant can overwrite it. On failed admission publish every ancestor
//! before entering dispatch; every suspended caller then reloads completely.
use super::{emit::Emitter, writeback::CpuFields};
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, Value, types,
};

const PARENT: i32 = 0;
const ESCAPED: i32 = 8;
const COUNT: i32 = 16;
const PAIRS: i32 = 24;

impl Emitter<'_, '_> {
    pub(super) fn suspend(&mut self, held: &CpuFields) -> Value {
        // Only one callee is active at a time in this native frame. Reuse
        // its slot across call sites instead of multiplying the stack frame.
        let slot = *self.suspended.get_or_insert_with(|| {
            self.b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                PAIRS as u32 + self.registers.field_count() as u32 * 16,
                3,
            ))
        });
        let frame = self.b.ins().stack_addr(types::I64, slot, 0);
        self.b
            .ins()
            .store(MemFlagsData::trusted(), self.context, frame, PARENT);
        let zero = self.iconst(0);
        self.b
            .ins()
            .store(MemFlagsData::trusted(), zero, frame, ESCAPED);
        let count = self.iconst(held.len() as u64);
        self.b
            .ins()
            .store(MemFlagsData::trusted(), count, frame, COUNT);
        for (index, off) in held.iter().enumerate() {
            let at = PAIRS + index as i32 * 16;
            let offset = self.iconst(off as u64);
            let value = self.registers.read(self.b, off);
            self.b
                .ins()
                .store(MemFlagsData::trusted(), offset, frame, at);
            self.b
                .ins()
                .store(MemFlagsData::trusted(), value, frame, at + 8);
        }
        frame
    }

    pub(super) fn reload_suspended(&mut self, frame: Value, written: &CpuFields) {
        let escaped = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), frame, ESCAPED);
        let full = self.b.create_block();
        let exact = self.b.create_block();
        let join = self.b.create_block();
        self.b.ins().brif(escaped, full, &[], exact, &[]);
        self.b.switch_to_block(full);
        self.registers.reload(self.b, self.cpu);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(exact);
        self.registers.reload_fields(self.b, self.cpu, written);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
    }

    pub(super) fn publish_ancestors(&mut self) {
        let frames = self.b.create_block();
        let body = self.b.create_block();
        let pairs = self.b.create_block();
        let copy = self.b.create_block();
        let next = self.b.create_block();
        let done = self.b.create_block();
        self.b.append_block_param(frames, types::I64);
        self.b.append_block_param(pairs, types::I64);
        self.b.append_block_param(pairs, types::I64);
        self.b.ins().jump(frames, &[self.context.into()]);
        self.b.switch_to_block(frames);
        let frame = self.b.block_params(frames)[0];
        self.b.ins().brif(frame, body, &[], done, &[]);
        self.b.switch_to_block(body);
        let one = self.iconst(1);
        self.b
            .ins()
            .store(MemFlagsData::trusted(), one, frame, ESCAPED);
        let count = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), frame, COUNT);
        let start = self.b.ins().iadd_imm_s(frame, PAIRS as i64);
        self.b.ins().jump(pairs, &[start.into(), count.into()]);
        self.b.switch_to_block(pairs);
        let pair = self.b.block_params(pairs)[0];
        let remaining = self.b.block_params(pairs)[1];
        self.b.ins().brif(remaining, copy, &[], next, &[]);
        self.b.switch_to_block(copy);
        let off = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), pair, 0);
        let value = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), pair, 8);
        let address = self.b.ins().iadd(self.cpu, off);
        self.b
            .ins()
            .store(MemFlagsData::trusted(), value, address, 0);
        let pair = self.b.ins().iadd_imm_s(pair, 16);
        let remaining = self.b.ins().iadd_imm_s(remaining, -1);
        self.b.ins().jump(pairs, &[pair.into(), remaining.into()]);
        self.b.switch_to_block(next);
        let parent = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), frame, PARENT);
        self.b.ins().jump(frames, &[parent.into()]);
        self.b.switch_to_block(done);
    }
}
