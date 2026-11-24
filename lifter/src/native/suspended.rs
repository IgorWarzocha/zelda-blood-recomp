//! Stack-owned unpublished ancestors of a summarized native call.
//!
//! A held field is outside the callee's entire transitive effect set, so no
//! descendant can overwrite it. On failed admission publish every ancestor
//! before entering dispatch. Returning callers reacquire the fields their
//! continuation can observe. Unsupported control retains a complete reload.
use super::{
    emit::Emitter,
    writeback::{CpuFields, FIELD_WORDS},
};
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, Value, types,
};

const PARENT: i32 = 0;
const ESCAPED: i32 = 8;
const MASKS: i32 = 16;
const VALUES: i32 = MASKS + FIELD_WORDS as i32 * 8;

impl Emitter<'_, '_> {
    pub(super) fn suspend(&mut self, held: &CpuFields) -> Value {
        // Only one callee is active at a time in this native frame. Reuse
        // its slot across call sites instead of multiplying the stack frame.
        let slot = *self.suspended.get_or_insert_with(|| {
            self.b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                VALUES as u32 + self.registers.field_count() as u32 * 8,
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
        // The Cpu ABI already gives each field an exact bit identity. Carry
        // those masks once instead of rebuilding an (offset, value) row for
        // every suspended register at every dynamic call.
        for (index, word) in held.words().into_iter().enumerate() {
            let mask = self.iconst(word);
            self.b.ins().store(
                MemFlagsData::trusted(),
                mask,
                frame,
                MASKS + index as i32 * 8,
            );
        }
        for (index, off) in held.iter().enumerate() {
            let at = VALUES + index as i32 * 8;
            let value = self.registers.read(self.b, off);
            self.b
                .ins()
                .store(MemFlagsData::trusted(), value, frame, at);
        }
        frame
    }

    pub(super) fn reload_suspended(
        &mut self,
        frame: Value,
        written: &CpuFields,
        live: Option<CpuFields>,
    ) {
        let escaped = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), frame, ESCAPED);
        let full = self.b.create_block();
        let exact = self.b.create_block();
        let join = self.b.create_block();
        self.b.set_cold_block(full);
        self.b.ins().brif(escaped, full, &[], exact, &[]);
        self.b.switch_to_block(full);
        self.registers.resume(self.b, self.cpu, live);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(exact);
        self.registers.reload_fields(self.b, self.cpu, written);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
    }

    pub(super) fn publish_ancestors(&mut self) {
        let frames = self.b.create_block();
        let body = self.b.create_block();
        let publish = self.b.create_block();
        let next = self.b.create_block();
        let done = self.b.create_block();
        self.b.append_block_param(frames, types::I64);
        self.b.ins().jump(frames, &[self.context.into()]);
        self.b.switch_to_block(frames);
        let frame = self.b.block_params(frames)[0];
        self.b.ins().brif(frame, body, &[], done, &[]);
        self.b.switch_to_block(body);
        // Once published, memory is authoritative until this caller resumes.
        // Another host entry may change these fields. Replaying the original
        // suspended values would overwrite that newer state.
        let escaped = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), frame, ESCAPED);
        self.b.ins().brif(escaped, next, &[], publish, &[]);
        self.b.switch_to_block(publish);
        let one = self.iconst(1);
        self.b
            .ins()
            .store(MemFlagsData::trusted(), one, frame, ESCAPED);
        let mut values = self.b.ins().iadd_imm_s(frame, VALUES as i64);
        // Word order and trailing-bit order preserve the old ascending Cpu
        // publication order, including independently held vector halves.
        for index in 0..FIELD_WORDS {
            let mask = self.b.ins().load(
                types::I64,
                MemFlagsData::trusted(),
                frame,
                MASKS + index as i32 * 8,
            );
            values = self.publish_word(mask, values, index * 64 * 8);
        }
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        let parent = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), frame, PARENT);
        self.b.ins().jump(frames, &[parent.into()]);
        self.b.switch_to_block(done);
    }

    fn publish_word(&mut self, mask: Value, values: Value, base: usize) -> Value {
        let bits = self.b.create_block();
        let copy = self.b.create_block();
        let done = self.b.create_block();
        self.b.append_block_param(bits, types::I64);
        self.b.append_block_param(bits, types::I64);
        self.b.append_block_param(done, types::I64);
        self.b.ins().jump(bits, &[mask.into(), values.into()]);
        self.b.switch_to_block(bits);
        let mask = self.b.block_params(bits)[0];
        let values = self.b.block_params(bits)[1];
        self.b.ins().brif(mask, copy, &[], done, &[values.into()]);
        self.b.switch_to_block(copy);
        let field = self.b.ins().ctz(mask);
        let offset = self.b.ins().ishl_imm_u(field, 3);
        let offset = self.b.ins().iadd_imm_s(offset, base as i64);
        let address = self.b.ins().iadd(self.cpu, offset);
        let value = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), values, 0);
        self.b
            .ins()
            .store(MemFlagsData::trusted(), value, address, 0);
        let values = self.b.ins().iadd_imm_s(values, 8);
        let less = self.b.ins().iadd_imm_s(mask, -1);
        let mask = self.b.ins().band(mask, less);
        self.b.ins().jump(bits, &[mask.into(), values.into()]);
        self.b.switch_to_block(done);
        self.b.block_params(done)[0]
    }
}
