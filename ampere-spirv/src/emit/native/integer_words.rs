//! Exact wide integer arithmetic expressed in the host's 32-bit ALU domain.
use super::*;

impl Gen {
    pub(super) fn native_add_carry(&mut self, a: u32, b: u32) -> [u32; 2] {
        let pair = self.module.with_id(149, self.pair_ty, &[a, b]);
        [
            self.module.with_id(81, self.uint_ty, &[pair, 0]),
            self.module.with_id(81, self.uint_ty, &[pair, 1]),
        ]
    }

    pub(super) fn native_multiply_words(&mut self, a: u32, b: u32, signed: bool) -> [u32; 2] {
        let (a, b, ty, pair_ty, opcode) = if signed {
            (
                self.bitcast(self.int_ty, a),
                self.bitcast(self.int_ty, b),
                self.int_ty,
                self.module.type_struct(&[self.int_ty, self.int_ty]),
                152,
            )
        } else {
            (a, b, self.uint_ty, self.pair_ty, 151)
        };
        let product = self.module.with_id(opcode, pair_ty, &[a, b]);
        [0, 1].map(|component| {
            let value = self.module.with_id(81, ty, &[product, component]);
            if signed {
                self.bitcast(self.uint_ty, value)
            } else {
                value
            }
        })
    }

    pub(super) fn native_add_words(
        &mut self,
        a: [u32; 2],
        b: [u32; 2],
        carry_live: bool,
    ) -> ([u32; 2], u32) {
        let [low, low_carry] = self.native_add_carry(a[0], b[0]);
        let (high, carry) = if carry_live {
            let [high, first] = self.native_add_carry(a[1], b[1]);
            let [high, second] = self.native_add_carry(high, low_carry);
            let carry = self.module.with_id(197, self.uint_ty, &[first, second]);
            let carry = self.module.with_id(171, self.bool_ty, &[carry, self.zero]);
            (high, carry)
        } else {
            let high = self.module.with_id(128, self.uint_ty, &[a[1], b[1]]);
            let high = self.module.with_id(128, self.uint_ty, &[high, low_carry]);
            (high, self.false_id)
        };
        ([low, high], carry)
    }
}
