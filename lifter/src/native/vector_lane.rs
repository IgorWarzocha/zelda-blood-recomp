//! Borrow a single lane without leaving an already packed register owner.
use super::{
    emit::{Emitter, int_type},
    registers::vector_offset,
};
use cranelift_codegen::ir::{InstBuilder, Type, Value, types::*};

impl Emitter<'_, '_> {
    pub(super) fn read_vector_lane(&mut self, reg: u8, size: u8, index: u8) -> Value {
        let ty = int_type(1 << size);
        if self.registers.is_packed(reg) {
            let bits = self.vector_i64(reg, true);
            let lanes = self.little_bitcast(lane_type(size), bits);
            return self.b.ins().extractlane(lanes, index);
        }
        let byte = u16::from(index) << size;
        let low = self.load_cpu(vector_offset(reg, byte >= 8));
        let shift = i64::from((byte & 7) << 3);
        let bits = if shift == 0 {
            low
        } else {
            self.b.ins().ushr_imm_u(low, shift)
        };
        if ty == I64 {
            bits
        } else {
            self.b.ins().ireduce(ty, bits)
        }
    }

    pub(super) fn write_vector_lane(&mut self, reg: u8, size: u8, index: u8, value: Value) {
        if self.registers.is_packed(reg) {
            let bits = self.vector_i64(reg, true);
            let lanes = self.little_bitcast(lane_type(size), bits);
            let lanes = self.b.ins().insertlane(lanes, value, index);
            let bits = self.little_bitcast(I64X2, lanes);
            self.registers.write_vector(self.b, reg, false, bits);
            return;
        }
        let byte = u16::from(index) << size;
        let field = vector_offset(reg, byte >= 8);
        let shift = i64::from((byte & 7) << 3);
        let bits = if size == 3 {
            value
        } else {
            let mask = ((1u64 << (8 << size)) - 1) << shift;
            let old = self.load_cpu(field);
            let keep = self.b.ins().band_imm_u(old, !mask as i64);
            let part = self.b.ins().uextend(I64, value);
            let part = self.b.ins().ishl_imm_u(part, shift);
            self.b.ins().bor(keep, part)
        };
        self.store_cpu(field, bits);
    }

    /// INS takes both source and destination from the same pre-write SSA
    /// state. If both are packed, keep the whole copy in one vector shuffle.
    pub(super) fn copy_vector_lane(
        &mut self,
        dst: u8,
        d_index: u8,
        src: u8,
        s_index: u8,
        size: u8,
    ) {
        if self.registers.is_packed(dst) && self.registers.is_packed(src) {
            let bytes = 1usize << size;
            let d = usize::from(d_index) * bytes;
            let s = usize::from(s_index) * bytes;
            let mask: [u8; 16] = std::array::from_fn(|i| {
                if (d..d + bytes).contains(&i) {
                    (16 + s + i - d) as u8
                } else {
                    i as u8
                }
            });
            let old = self.vector_i64(dst, true);
            let source = self.vector_i64(src, true);
            let old = self.little_bitcast(I8X16, old);
            let source = self.little_bitcast(I8X16, source);
            let mask = self.b.func.dfg.immediates.push(mask.as_slice().into());
            let bits = self.b.ins().shuffle(old, source, mask);
            let bits = self.little_bitcast(I64X2, bits);
            self.registers.write_vector(self.b, dst, false, bits);
        } else {
            let value = self.read_vector_lane(src, size, s_index);
            self.write_vector_lane(dst, size, d_index, value);
        }
    }
}

fn lane_type(size: u8) -> Type {
    [I8X16, I16X8, I32X4, I64X2][usize::from(size)]
}
