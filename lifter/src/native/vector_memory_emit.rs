//! Carry ordered guest accesses directly between memory and private SIMD SSA.
//! A deinterleave is not permission to merge independently faultable elements.
use super::{
    a64::vector_memory::{Layout, Plan},
    emit::{Emitter, int_type},
    registers::{clear_upper, vector_offset},
};
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Type, Value, types::*};

impl Emitter<'_, '_> {
    pub(super) fn vector_memory(&mut self, plan: Plan, base: Value) {
        let width = if plan.wide { 16 } else { 8 };
        match plan.layout {
            Layout::Contiguous { .. } => {
                for (i, reg) in plan.registers().enumerate() {
                    let offset = i as i32 * width;
                    if plan.load {
                        let value = if plan.wide {
                            // LD1 of whole registers is already one exact
                            // unaligned 128-bit access per Q register.
                            self.structure_load(I64X2, base, offset)
                        } else {
                            let low = self.structure_load(I64, base, offset);
                            self.b.ins().scalar_to_vector(I64X2, low)
                        };
                        self.registers.write_vector(self.b, reg, false, value);
                    } else {
                        let value = if plan.wide {
                            self.vector_i64(reg, true)
                        } else {
                            self.load_cpu(vector_offset(reg, false))
                        };
                        self.structure_store(value, base, offset);
                    }
                }
            }
            Layout::Interleaved { size, registers } => {
                let lane = int_type(1 << size);
                let ty = vector_type(size);
                let zero = self.b.ins().iconst(lane, 0);
                let empty = self.b.ins().splat(ty, zero);
                let mut values = [empty; 4];
                if !plan.load {
                    for (i, reg) in plan.registers().enumerate() {
                        let value = self.vector_i64(reg, plan.wide);
                        values[i] = self.little_bitcast(ty, value);
                    }
                }
                for index in 0..width >> size {
                    for i in 0..registers {
                        let offset = (index * i32::from(registers) + i32::from(i)) << size;
                        let value = &mut values[usize::from(i)];
                        if plan.load {
                            let loaded = self.structure_load(lane, base, offset);
                            *value = self.b.ins().insertlane(*value, loaded, index as u8);
                        } else {
                            let part = self.b.ins().extractlane(*value, index as u8);
                            self.structure_store(part, base, offset);
                        }
                    }
                }
                if plan.load {
                    for (value, reg) in values.into_iter().zip(plan.registers()) {
                        let bits = self.little_bitcast(I64X2, value);
                        self.registers.write_vector(self.b, reg, false, bits);
                    }
                }
            }
            Layout::Lane { size, index, .. } => {
                let lane = int_type(1 << size);
                let byte = u16::from(index) << size;
                let shift = i64::from((byte & 7) << 3);
                for (i, reg) in plan.registers().enumerate() {
                    let offset = (i as i32) << size;
                    let field = vector_offset(reg, byte >= 8);
                    if plan.load {
                        let part = self.structure_load(lane, base, offset);
                        let value = if lane == I64 {
                            part
                        } else {
                            let mask = ((1u64 << lane.bits()) - 1) << shift;
                            let old = self.load_cpu(field);
                            let keep = self.b.ins().band_imm_u(old, !mask as i64);
                            let part = self.b.ins().uextend(I64, part);
                            let part = self.b.ins().ishl_imm_u(part, shift);
                            self.b.ins().bor(keep, part)
                        };
                        self.store_cpu(field, value);
                    } else {
                        let old = self.load_cpu(field);
                        let part = self.b.ins().ushr_imm_u(old, shift);
                        let part = if lane == I64 {
                            part
                        } else {
                            self.b.ins().ireduce(lane, part)
                        };
                        self.structure_store(part, base, offset);
                    }
                }
            }
            Layout::Replicate { size, .. } => {
                let lane = int_type(1 << size);
                let ty = vector_type(size);
                let mut loaded = [None; 4];
                for (i, _) in plan.registers().enumerate() {
                    loaded[i] = Some(self.structure_load(lane, base, (i as i32) << size));
                }
                for (value, reg) in loaded.into_iter().zip(plan.registers()) {
                    let value = self.b.ins().splat(ty, value.unwrap());
                    let bits = self.little_bitcast(I64X2, value);
                    let bits = if plan.wide {
                        bits
                    } else {
                        clear_upper(self.b, bits)
                    };
                    self.registers.write_vector(self.b, reg, false, bits);
                }
            }
        }
    }

    fn structure_load(&mut self, ty: Type, base: Value, offset: i32) -> Value {
        self.b.ins().load(ty, MemFlagsData::new(), base, offset)
    }

    fn structure_store(&mut self, value: Value, base: Value, offset: i32) {
        self.b.ins().store(MemFlagsData::new(), value, base, offset);
    }
}

fn vector_type(size: u8) -> Type {
    [I8X16, I16X8, I32X4, I64X2][usize::from(size)]
}
