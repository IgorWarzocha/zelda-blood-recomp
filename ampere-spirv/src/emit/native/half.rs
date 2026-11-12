//! Native packed-half source formats, scalar extraction and min/max selection.
use super::*;
use crate::instruction::Word;

impl Gen {
    pub(super) fn native_half_add(&mut self, word: Word, guard: Guard) -> Result<(), Error> {
        if word.bits(76, 1) != 0
            || word.bits(79, 2) != 0
            || word.bits(81, 10) != 0
            || word.bits(91, 1) != 0
        {
            return Err(self.native_mode(word));
        }
        let a = crate::decode::half_source(word, 0).map_err(|()| self.native_mode(word))?;
        let which = if word.opcode() == 0x230 { 1 } else { 2 };
        let b = crate::decode::half_source(word, which).map_err(|()| self.native_mode(word))?;
        let destination = Dest::Reg(word.bits(16, 8) as u8);
        if word.bits(78, 1) != 0 {
            // HADD2.F32 with -RZ extracts the selected half into a scalar F32;
            // repacking it would turn the following scalar arithmetic into bit reinterpretation.
            if !matches!(a.value.val, Val::Reg(255))
                || !a.negate
                || a.absolute
                || a.swizzle != 0
                || b.swizzle < 2
                || word.bits(77, 1) != 0
            {
                return Err(self.native_mode(word));
            }
            let packed = self.operand(b.value, false)?;
            let scalar = self.native_half_lane(packed, b.swizzle, 0, b.absolute, b.negate);
            let value = self.bitcast(self.uint_ty, scalar);
            self.write(destination, value, guard);
            return Ok(());
        }
        let left = self.operand(a.value, false)?;
        let right = self.operand(b.value, false)?;
        let mut values = Vec::new();
        for lane in 0..2 {
            let left = self.native_half_lane(left, a.swizzle, lane, a.absolute, a.negate);
            let right = self.native_half_lane(right, b.swizzle, lane, b.absolute, b.negate);
            let mut value = self.module.with_id(129, self.float_ty, &[left, right]);
            if word.bits(77, 1) != 0 {
                let zero = self.fconst(0f32.to_bits());
                let one = self.fconst(1f32.to_bits());
                value = self
                    .module
                    .ext(self.float_ty, self.glsl, 80, &[value, zero]);
                value = self.module.ext(self.float_ty, self.glsl, 79, &[value, one]);
            }
            values.push(value);
        }
        let pair = self.module.with_id(80, self.vec2, &values);
        let value = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        self.write(destination, value, guard);
        Ok(())
    }

    fn native_half_lane(
        &mut self,
        packed: u32,
        swizzle: u32,
        lane: usize,
        absolute: bool,
        negate: bool,
    ) -> u32 {
        let mut value = if swizzle == 1 {
            self.bitcast(self.float_ty, packed)
        } else {
            let pair = self.unpack(packed);
            if swizzle == 3 || (swizzle == 0 && lane == 1) {
                pair.1
            } else {
                pair.0
            }
        };
        if absolute {
            value = self.module.ext(self.float_ty, self.glsl, 4, &[value]);
        }
        if negate {
            value = self.module.fneg(self.float_ty, value);
        }
        value
    }

    pub(super) fn native_half_minmax(&mut self, word: Word, guard: Guard) -> Result<(), Error> {
        if word.bits(76, 11) != 0 || word.bits(91, 1) != 0 {
            return Err(self.native_mode(word));
        }
        let a = crate::decode::half_source(word, 0).map_err(|()| self.native_mode(word))?;
        let b = crate::decode::half_source(word, 1).map_err(|()| self.native_mode(word))?;
        let left = self.operand(a.value, false)?;
        let right = self.operand(b.value, false)?;
        let condition = self.guard(Guard {
            slot: word.bits(87, 3) as u8,
            negate: word.bits(90, 1) != 0,
            uniform: false,
        });
        let mut output = Vec::new();
        for lane in 0..2 {
            let left = self.native_half_lane(left, a.swizzle, lane, a.absolute, a.negate);
            let right = self.native_half_lane(right, b.swizzle, lane, b.absolute, b.negate);
            let min = self
                .module
                .ext(self.float_ty, self.glsl, 79, &[left, right]);
            let max = self
                .module
                .ext(self.float_ty, self.glsl, 80, &[left, right]);
            output.push(
                self.module
                    .with_id(169, self.float_ty, &[condition, min, max]),
            );
        }
        let pair = self.module.with_id(80, self.vec2, &output);
        let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        self.write(Dest::Reg(word.bits(16, 8) as u8), packed, guard);
        Ok(())
    }
}
