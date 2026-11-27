//! Exact wide integer arithmetic expressed in the host's 32-bit ALU domain.
use super::*;

impl Gen {
    pub(super) fn native_add_carry(&mut self, a: u32, b: u32) -> [u32; 2] {
        let pair = spv_binary!(self.module, OpIAddCarry, self.pair_ty, a, b);
        [
            self.module.extract(self.uint_ty, pair, 0),
            self.module.extract(self.uint_ty, pair, 1),
        ]
    }

    pub(super) fn native_multiply_words(&mut self, a: u32, b: u32, signed: bool) -> [u32; 2] {
        let (product, ty) = if signed {
            let a = self.bitcast(self.int_ty, a);
            let b = self.bitcast(self.int_ty, b);
            let pair = self.module.type_struct(&[self.int_ty, self.int_ty]);
            (
                spv_binary!(self.module, OpSMulExtended, pair, a, b),
                self.int_ty,
            )
        } else {
            (
                spv_binary!(self.module, OpUMulExtended, self.pair_ty, a, b),
                self.uint_ty,
            )
        };
        [0, 1].map(|component| {
            let value = self.module.extract(ty, product, component);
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
            let carry = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, first, second);
            let carry = spv_binary!(self.module, OpINotEqual, self.bool_ty, carry, self.zero);
            (high, carry)
        } else {
            let high = spv_binary!(self.module, OpIAdd, self.uint_ty, a[1], b[1]);
            let high = spv_binary!(self.module, OpIAdd, self.uint_ty, high, low_carry);
            (high, self.false_id)
        };
        ([low, high], carry)
    }
}
