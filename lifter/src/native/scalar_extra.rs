//! Integer operations whose AArch64 edge behaviour differs from host traps.
use super::{a64::ops::Op, emit::Emitter};
use cranelift_codegen::ir::{InstBuilder, Value, condcodes::IntCC, types};

impl Emitter<'_, '_> {
    pub(super) fn extra_scalar(&mut self, op: Op, v: &[Value]) -> Value {
        match op {
            Op::Udiv64 | Op::Udiv32 | Op::Sdiv64 | Op::Sdiv32 => self.divide(op, v[0], v[1]),
            Op::Cls64 | Op::Cls32 => {
                let narrow = op == Op::Cls32;
                let a = if narrow { self.r32(v[0]) } else { v[0] };
                let sign = self.b.ins().sshr_imm_u(a, if narrow { 31 } else { 63 });
                let bits = self.b.ins().bxor(a, sign);
                let leading = self.b.ins().clz(bits);
                let result = self.b.ins().iadd_imm_u(leading, -1);
                if narrow { self.z64(result) } else { result }
            }
            Op::Rev32x2 => {
                let swapped = self.b.ins().bswap(v[0]);
                self.b.ins().rotr_imm_u(swapped, 32)
            }
            Op::Rev16x4 | Op::Rev16x2 => {
                let mask = if op == Op::Rev16x2 {
                    0x00ff00ff
                } else {
                    0x00ff00ff00ff00ff
                };
                let lo = self.b.ins().band_imm_u(v[0], mask);
                let lo = self.b.ins().ishl_imm_u(lo, 8);
                let hi = self.b.ins().ushr_imm_u(v[0], 8);
                let hi = self.b.ins().band_imm_u(hi, mask);
                self.b.ins().bor(lo, hi)
            }
            _ => unreachable!("validated extra scalar operation"),
        }
    }

    fn divide(&mut self, op: Op, a: Value, b: Value) -> Value {
        let narrow = matches!(op, Op::Udiv32 | Op::Sdiv32);
        let signed = matches!(op, Op::Sdiv32 | Op::Sdiv64);
        let (a, b) = if narrow {
            (self.r32(a), self.r32(b))
        } else {
            (a, b)
        };
        let ty = if narrow { types::I32 } else { types::I64 };
        let zero = self.b.ins().iconst(ty, 0);
        let one = self.b.ins().iconst(ty, 1);
        let is_zero = self.b.ins().icmp_imm_u(IntCC::Equal, b, 0);
        let safe_b = self.b.ins().select(is_zero, one, b);
        let quotient = if signed {
            let minimum = if narrow { i32::MIN as i64 } else { i64::MIN };
            let is_min = self.b.ins().icmp_imm_u(IntCC::Equal, a, minimum);
            let is_minus_one = self.b.ins().icmp_imm_u(IntCC::Equal, b, -1);
            let overflow = self.b.ins().band(is_min, is_minus_one);
            let safe_b = self.b.ins().select(overflow, one, safe_b);
            // Dividing MIN by one produces MIN, the required guest result for
            // MIN/-1, without ever executing the host overflow case.
            self.b.ins().sdiv(a, safe_b)
        } else {
            self.b.ins().udiv(a, safe_b)
        };
        let result = self.b.ins().select(is_zero, zero, quotient);
        if narrow { self.z64(result) } else { result }
    }
}
