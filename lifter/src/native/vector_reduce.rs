//! Native saturation and horizontal operations with exact guest lane widths.
use super::{emit::Emitter, vector_int_emit::lane_type};
use cranelift_codegen::ir::{InstBuilder, Type, Value, condcodes::IntCC, types::*};

impl Emitter<'_, '_> {
    pub(super) fn saturating_lanes(
        &mut self,
        ty: Type,
        a: Value,
        b: Value,
        sub: bool,
        unsigned: bool,
    ) -> Value {
        if matches!(ty, I8X16 | I16X8) {
            return match (sub, unsigned) {
                (false, false) => self.b.ins().sadd_sat(a, b),
                (false, true) => self.b.ins().uadd_sat(a, b),
                (true, false) => self.b.ins().ssub_sat(a, b),
                (true, true) => self.b.ins().usub_sat(a, b),
            };
        }
        let result = if sub {
            self.b.ins().isub(a, b)
        } else {
            self.b.ins().iadd(a, b)
        };
        if unsigned {
            let carry = if sub {
                self.lane_mask(IntCC::UnsignedLessThan, a, b)
            } else {
                self.lane_mask(IntCC::UnsignedLessThan, result, a)
            };
            return if sub {
                self.b.ins().band_not(result, carry)
            } else {
                self.b.ins().bor(result, carry)
            };
        }
        let xor = |e: &mut Self, x, y| e.b.ins().bxor(x, y);
        let changed = xor(self, a, result);
        let signs = if sub {
            xor(self, a, b)
        } else {
            xor(self, b, result)
        };
        let overflow = self.b.ins().band(changed, signs);
        let zero = self.integer_constant(ty, 0);
        let overflow = self.lane_mask(IntCC::SignedLessThan, overflow, zero);
        let sign = self.b.ins().sshr_imm_u(a, i64::from(ty.lane_bits() - 1));
        let max = self.integer_constant(ty, i64::MAX >> (64 - ty.lane_bits()));
        let bound = self.b.ins().bxor(sign, max);
        self.b.ins().bitselect(overflow, bound, result)
    }

    pub(super) fn saturating_shift(
        &mut self,
        value: Value,
        amount: u8,
        in_unsigned: bool,
        out_unsigned: bool,
    ) -> Value {
        let ty = self.b.func.dfg.value_type(value);
        let width = ty.lane_bits() as u8;
        assert!(amount < width);
        let cast = !in_unsigned && out_unsigned;
        let value = if cast {
            let zero = self.integer_constant(ty, 0);
            self.b.ins().smax(value, zero)
        } else {
            value
        };
        if amount == 0 {
            return value;
        }
        let upper_bits = if out_unsigned {
            u64::MAX >> (64 - width)
        } else {
            u64::MAX >> (65 - width)
        };
        let upper = self.integer_constant(ty, (upper_bits >> amount) as i64);
        let upper_result = self.integer_constant(ty, upper_bits as i64);
        let shift = self.b.ins().ishl_imm_u(value, i64::from(amount));
        let over = self.lane_mask(
            if out_unsigned {
                IntCC::UnsignedGreaterThan
            } else {
                IntCC::SignedGreaterThan
            },
            value,
            upper,
        );
        let result = self.b.ins().bitselect(over, upper_result, shift);
        if out_unsigned {
            return result;
        }
        let minimum = i64::MIN >> (64 - width);
        let lower = self.integer_constant(ty, minimum >> amount);
        let lower_result = self.integer_constant(ty, minimum);
        let under = self.lane_mask(IntCC::SignedLessThan, value, lower);
        self.b.ins().bitselect(under, lower_result, result)
    }

    pub(super) fn half_subtract(&mut self, a: Value, b: Value, unsigned: bool) -> Value {
        let ty = self.b.func.dfg.value_type(a);
        // floor((a-b)/2) = floor(a/2) - floor(b/2) - (!a0 && b0).
        // Each half lane fits, and final wrap is the architectural low lane.
        let half = |e: &mut Self, x| {
            if unsigned {
                e.b.ins().ushr_imm_u(x, 1)
            } else {
                e.b.ins().sshr_imm_u(x, 1)
            }
        };
        let a_half = half(self, a);
        let b_half = half(self, b);
        let diff = self.b.ins().isub(a_half, b_half);
        let borrow = self.b.ins().band_not(b, a);
        let one = self.integer_constant(ty, 1);
        let borrow = self.b.ins().band(borrow, one);
        self.b.ins().isub(diff, borrow)
    }

    pub(super) fn saturating_narrow(
        &mut self,
        source: Value,
        size: u8,
        in_unsigned: bool,
        out_unsigned: bool,
    ) -> Value {
        let ty = self.b.func.dfg.value_type(source);
        if ty.is_vector() && size < 2 && !in_unsigned {
            return if out_unsigned {
                self.b.ins().unarrow(source, source)
            } else {
                self.b.ins().snarrow(source, source)
            };
        }
        let bits = 8 << size;
        if in_unsigned {
            let max = self.integer_constant(ty, (1 << bits) - 1);
            return self.b.ins().umin(source, max);
        }
        let (min, max) = if out_unsigned {
            (0, (1 << bits) - 1)
        } else {
            (-(1 << (bits - 1)), (1 << (bits - 1)) - 1)
        };
        let min = self.integer_constant(ty, min);
        let max = self.integer_constant(ty, max);
        let lower = self.b.ins().smax(source, min);
        self.b.ins().smin(lower, max)
    }

    pub(super) fn widen_pairs(&mut self, x: Value, size: u8, unsigned: bool) -> Value {
        if size < 2 {
            let (lo, hi) = if unsigned {
                (self.b.ins().uwiden_low(x), self.b.ins().uwiden_high(x))
            } else {
                (self.b.ins().swiden_low(x), self.b.ins().swiden_high(x))
            };
            return self.b.ins().iadd_pairwise(lo, hi);
        }
        // Pair 32-bit words in their containing 64-bit lane. Extract
        // low and high numerically; no scalar lane round trips.
        let wide = self.little_bitcast(I64X2, x);
        let low = if unsigned {
            let mask = self.integer_constant(I64X2, 0xffff_ffff);
            self.b.ins().band(wide, mask)
        } else {
            let bits = self.b.ins().ishl_imm_u(wide, 32);
            self.b.ins().sshr_imm_u(bits, 32)
        };
        let high = if unsigned {
            self.b.ins().ushr_imm_u(wide, 32)
        } else {
            self.b.ins().sshr_imm_u(wide, 32)
        };
        self.b.ins().iadd(low, high)
    }

    pub(super) fn reduce_lanes(
        &mut self,
        mut x: Value,
        mut size: u8,
        mut count: u8,
        op: u8,
        unsigned: bool,
    ) -> Value {
        if op == 1 {
            x = self.widen_pairs(x, size, unsigned);
            size += 1;
            count /= 2;
        }
        let ty = lane_type(size, true);
        let bytes = 1usize << size;
        let mut distance = usize::from(count) / 2;
        while distance != 0 {
            let mask = std::array::from_fn(|i| ((i / bytes ^ distance) * bytes + i % bytes) as u8);
            let other = self.lane_shuffle(x, x, mask, ty);
            x = if op <= 1 {
                self.b.ins().iadd(x, other)
            } else {
                self.minmax(x, other, op == 2, unsigned)
            };
            distance /= 2;
        }
        let scalar = self.b.ins().extractlane(x, 0);
        self.pack_integer(scalar, size, 1)
    }
}
