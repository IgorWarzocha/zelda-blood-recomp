//! AdvSIMD shift counts saturate at lane width. CLIF shifts mask counts,
//! so reduce the amount only after establishing the out-of-range result.
use super::emit::Emitter;
use cranelift_codegen::ir::{InstBuilder, Value, condcodes::IntCC, types::*};

impl Emitter<'_, '_> {
    pub(super) fn shift_right(
        &mut self,
        x: Value,
        amount: u8,
        unsigned: bool,
        round: bool,
    ) -> Value {
        if amount == 0 {
            return x;
        }
        let ty = self.b.func.dfg.value_type(x);
        let width = ty.lane_bits() as u8;
        let quotient = if unsigned {
            if amount >= width {
                self.integer_constant(ty, 0)
            } else {
                self.b.ins().ushr_imm_u(x, i64::from(amount))
            }
        } else {
            self.b.ins().sshr_imm_u(x, i64::from(amount.min(width - 1)))
        };
        if !round {
            return quotient;
        }
        if amount > width {
            return self.integer_constant(ty, 0);
        }
        // Split (x + 2^(k-1)) >> k into its quotient and rounding
        // bit. Adding the bias in the original lane could overflow.
        let bit = self.b.ins().ushr_imm_u(x, i64::from(amount - 1));
        let one = self.integer_constant(ty, 1);
        let bit = self.b.ins().band(bit, one);
        self.b.ins().iadd(quotient, bit)
    }

    pub(super) fn shift_insert(&mut self, x: Value, old: Value, amount: u8, left: bool) -> Value {
        let ty = self.b.func.dfg.value_type(x);
        let width = ty.lane_bits() as u8;
        if amount >= width {
            return old;
        }
        let bits = self.integer_constant(ty, -1);
        let (mask, shifted) = if left {
            (
                self.b.ins().ishl_imm_u(bits, i64::from(amount)),
                self.b.ins().ishl_imm_u(x, i64::from(amount)),
            )
        } else {
            (
                self.b.ins().ushr_imm_u(bits, i64::from(amount)),
                self.b.ins().ushr_imm_u(x, i64::from(amount)),
            )
        };
        let keep = self.b.ins().band_not(old, mask);
        self.b.ins().bor(keep, shifted)
    }

    pub(super) fn variable_shift(
        &mut self,
        x: Value,
        counts: Value,
        lanes: u8,
        unsigned: bool,
        round: bool,
    ) -> Value {
        if lanes == 1 {
            return self.shift_lane(x, counts, unsigned, round);
        }
        // The v3 backend exposes CLIF equal-count packed shifts only.
        // Small per-lane shapes can still stay entirely in SSA; wide
        // byte/halfword variable shapes use the existing helper.
        let ty = self.b.func.dfg.value_type(x);
        let mut v = self.integer_constant(ty, 0);
        for i in 0..lanes {
            let lane = self.b.ins().extractlane(x, i);
            let count = self.b.ins().extractlane(counts, i);
            let value = self.shift_lane(lane, count, unsigned, round);
            v = self.b.ins().insertlane(v, value, i);
        }
        v
    }

    fn shift_lane(&mut self, x: Value, count: Value, unsigned: bool, round: bool) -> Value {
        let ty = self.b.func.dfg.value_type(x);
        let width = i64::from(ty.lane_bits());
        let count = if ty == I8 {
            count
        } else {
            self.b.ins().ireduce(I8, count)
        };
        let count = self.b.ins().sextend(I32, count);
        let positive = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, count, 0);
        let zero = self.integer_constant(ty, 0);
        let valid_left = self
            .b
            .ins()
            .icmp_imm_u(IntCC::UnsignedLessThan, count, width);
        let shifted = self.b.ins().ishl(x, count);
        let left = self.b.ins().select(valid_left, shifted, zero);

        let distance = self.b.ins().ineg(count);
        let last = self.b.ins().iconst(I32, width - 1);
        let at = self.b.ins().umin(distance, last);
        let right = if unsigned {
            let valid = self
                .b
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, distance, width);
            let shifted = self.b.ins().ushr(x, at);
            self.b.ins().select(valid, shifted, zero)
        } else {
            self.b.ins().sshr(x, at)
        };
        let right = if round {
            let previous = self.b.ins().iadd_imm_s(distance, -1);
            let bits = self.b.ins().ushr(x, previous);
            let bit = self.b.ins().band_imm_u(bits, 1);
            let sum = self.b.ins().iadd(right, bit);
            let inside = self
                .b
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThanOrEqual, distance, width);
            self.b.ins().select(inside, sum, zero)
        } else {
            right
        };
        self.b.ins().select(positive, left, right)
    }
}
