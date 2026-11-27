//! HMUL2 source forms, lane modifiers and saturation before half rounding.
use super::*;

impl Gen {
    pub(in crate::emit::native) fn native_half_mul(
        &mut self,
        word: Word,
        guard: Guard,
    ) -> Result<(), Error> {
        if word.bits(78, 2) != 0 || word.bits(81, 10) != 0 || word.bits(91, 1) != 0 {
            return Err(self.native_mode(word));
        }
        let a = crate::decode::half_source(word, 0).map_err(|()| self.native_mode(word))?;
        let b = crate::decode::half_source(word, 1).map_err(|()| self.native_mode(word))?;
        let scalar_f32 = a.swizzle == 1 || b.swizzle == 1;
        let fmz = word.bits(76, 1) != 0;
        let flush = fmz || word.bits(80, 1) != 0;
        let a_bits = self.operand(a.value, false)?;
        let b_bits = self.operand(b.value, false)?;
        if !flush
            && let Some(value) = self.native_packed_half(
                packed_half::Operation::Multiply,
                &[(a, a_bits), (b, b_bits)],
                word.bits(77, 1) != 0,
            )
        {
            self.write(Dest::Reg(word.bits(16, 8) as u8), value, guard);
            return Ok(());
        }
        let mut values = Vec::with_capacity(2);
        for lane in 0..2 {
            let mut a = self.native_half_lane(a_bits, a.swizzle, lane, a.absolute, a.negate);
            let mut b = self.native_half_lane(b_bits, b.swizzle, lane, b.absolute, b.negate);
            if flush {
                // A scalar-F32 source promotes the other lane before arithmetic.
                a = self.native_half_flush(a, scalar_f32);
                b = self.native_half_flush(b, scalar_f32);
            }
            let mut value = spv_binary!(self.module, OpFMul, self.float_ty, a, b);
            if flush && scalar_f32 {
                value = self.native_half_flush(value, true);
            }
            if fmz {
                // D3D9 multiply: zero times NaN/infinity is positive zero.
                let zero = self.fconst(0);
                let a_zero = spv_binary!(self.module, OpFOrdEqual, self.bool_ty, a, zero);
                let b_zero = spv_binary!(self.module, OpFOrdEqual, self.bool_ty, b, zero);
                let any_zero = spv_binary!(self.module, OpLogicalOr, self.bool_ty, a_zero, b_zero);
                value = self.module.select(self.float_ty, any_zero, zero, value);
            }
            if word.bits(77, 1) != 0 {
                value = self.native_half_saturate(value);
            }
            values.push(value);
        }
        let pair = self.module.construct(self.vec2, &values);
        let mut value = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        if flush && !scalar_f32 {
            // Flush the rounded F16 product, not an F32 value just below the
            // normal threshold that can still round up to a normal half.
            value = self.native_half_flush_product(value);
        }
        self.write(Dest::Reg(word.bits(16, 8) as u8), value, guard);
        Ok(())
    }

    fn native_half_flush_product(&mut self, packed: u32) -> u32 {
        let exponent_mask = self.uconst(0x7c00);
        let sign_mask = self.uconst(0x8000);
        let lane_mask = self.uconst(0xffff);
        let mut result = self.zero;
        for lane in 0..2 {
            let shift = self.uconst(lane * 16);
            let bits = spv_shift!(
                self.module,
                OpShiftRightLogical,
                self.uint_ty,
                packed,
                shift
            );
            let bits = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, lane_mask);
            let exponent =
                spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, exponent_mask);
            let denormal = spv_binary!(self.module, OpIEqual, self.bool_ty, exponent, self.zero);
            let signed_zero = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, sign_mask);
            let bits = self
                .module
                .select(self.uint_ty, denormal, signed_zero, bits);
            let bits = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, bits, shift);
            result = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, result, bits);
        }
        result
    }
}
