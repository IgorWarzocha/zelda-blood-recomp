//! Route decoded FP inputs in SIMD rather than visiting each lane via a GPR.
use super::{
    a64::fp::{Arithmetic, Lane},
    emit::Emitter,
    registers::{clear_upper, vector_offset},
};
use cranelift_codegen::ir::{InstBuilder, Type, Value, types::*};

#[derive(Clone, Copy)]
struct Source {
    reg: u8,
    halves: u8,
}

impl Emitter<'_, '_> {
    pub(super) fn fp_operand(
        &mut self,
        operands: &[Option<Lane>; 4],
        plan: &Arithmetic,
        ty: Type,
        pad: u64,
    ) -> Value {
        let lanes = usize::from(plan.lanes);
        let first = operands[0].unwrap();
        let size = if plan.wide { 3 } else { 2 };
        let sign_mask = 1i64 << ((8 << size) - 1);
        if lanes == 1 {
            let value = self.read_vector_lane(first.reg, size, first.index);
            return if first.negate {
                self.b.ins().bxor_imm_s(value, sign_mask)
            } else {
                value
            };
        }
        let vector = if plan.wide { I64X2 } else { I32X4 };
        let sequential = operands[..lanes].iter().enumerate().all(|(i, lane)| {
            lane.is_some_and(|lane| lane.reg == first.reg && lane.index as usize == i)
        });
        let output = if sequential {
            let value = self.vector_i64(first.reg, plan.wide || lanes == 4);
            self.little_bitcast(vector, value)
        } else {
            let mut sources = [None; 2];
            let bytes = 1usize << size;
            let mut selectors = [0; 16];
            for (i, lane) in operands[..lanes].iter().copied().flatten().enumerate() {
                let source = sources
                    .iter()
                    .position(|s: &Option<Source>| s.is_none_or(|s| s.reg == lane.reg))
                    .expect("admitted FP operand uses at most two registers");
                let part = sources[source].get_or_insert(Source {
                    reg: lane.reg,
                    halves: 0,
                });
                part.halves |= 1 << (usize::from(lane.index) * bytes / 8);
                for byte in 0..bytes {
                    selectors[i * bytes + byte] =
                        (source * 16 + usize::from(lane.index) * bytes + byte) as u8;
                }
            }
            let mut values = [None; 2];
            for (i, source) in sources.into_iter().enumerate() {
                let Some(source) = source else { break };
                let (value, offset) = self.fp_lane_source(source);
                if offset != 0 {
                    for selector in &mut selectors[..lanes * bytes] {
                        if usize::from(*selector) / 16 == i {
                            *selector -= offset;
                        }
                    }
                }
                values[i] = Some(self.little_bitcast(I8X16, value));
            }
            let a = values[0].unwrap();
            let b = values[1].unwrap_or(a);
            let mask = self.b.func.dfg.immediates.push(selectors.as_slice().into());
            let bits = self.b.ins().shuffle(a, b, mask);
            let bits = self.little_bitcast(I64X2, bits);
            let bits = if lanes * bytes == 8 {
                clear_upper(self.b, bits)
            } else {
                bits
            };
            self.little_bitcast(vector, bits)
        };
        let mut value = output;
        if operands[..lanes].iter().any(|lane| lane.unwrap().negate) {
            let bytes = 1usize << size;
            let signed: [u8; 16] = std::array::from_fn(|i| {
                if (i + 1).is_multiple_of(bytes) && operands[i / bytes].is_some_and(|l| l.negate) {
                    0x80
                } else {
                    0
                }
            });
            let constant = self.b.func.dfg.constants.insert(signed.as_slice().into());
            let mask = self.b.ins().vconst(vector, constant);
            value = self.b.ins().bxor(value, mask);
        }
        // A .2S divisor must not execute inactive 0 / 0; the producer
        // has no other nonzero padding value.
        if !plan.wide && lanes == 2 && pad != 0 {
            debug_assert_eq!(ty, I32);
            let high = self.iconst(pad | (pad << 32));
            let bits = self.little_bitcast(I64X2, value);
            let bits = self.b.ins().insertlane(bits, high, 1);
            value = self.little_bitcast(vector, bits);
        }
        value
    }

    fn fp_lane_source(&mut self, source: Source) -> (Value, u8) {
        if self.registers.is_packed(source.reg) || source.halves == 3 {
            return (self.vector_i64(source.reg, true), 0);
        }
        let hi = source.halves == 2;
        let half = self.load_cpu(vector_offset(source.reg, hi));
        (
            self.b.ins().scalar_to_vector(I64X2, half),
            if hi { 8 } else { 0 },
        )
    }
}
