//! HMUL2 source forms, lane modifiers and saturation before half rounding.
use super::*;

impl Gen {
    pub(in crate::emit::native) fn native_half_mul(
        &mut self,
        word: Word,
        guard: Guard,
    ) -> Result<(), Error> {
        // FMZ (bit 76) and FTZ (bit 80) change arithmetic semantics. They must
        // not silently take the denorm-preserving multiply path.
        if word.bits(76, 1) != 0
            || word.bits(78, 3) != 0
            || word.bits(81, 10) != 0
            || word.bits(91, 1) != 0
        {
            return Err(self.native_mode(word));
        }
        let a = crate::decode::half_source(word, 0).map_err(|()| self.native_mode(word))?;
        let b = crate::decode::half_source(word, 1).map_err(|()| self.native_mode(word))?;
        let a_bits = self.operand(a.value, false)?;
        let b_bits = self.operand(b.value, false)?;
        let mut values = Vec::with_capacity(2);
        for lane in 0..2 {
            let a = self.native_half_lane(a_bits, a.swizzle, lane, a.absolute, a.negate);
            let b = self.native_half_lane(b_bits, b.swizzle, lane, b.absolute, b.negate);
            let mut value = self.module.with_id(133, self.float_ty, &[a, b]);
            if word.bits(77, 1) != 0 {
                value = self.native_half_saturate(value);
            }
            values.push(value);
        }
        let pair = self.module.with_id(80, self.vec2, &values);
        let value = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        self.write(Dest::Reg(word.bits(16, 8) as u8), value, guard);
        Ok(())
    }
}
