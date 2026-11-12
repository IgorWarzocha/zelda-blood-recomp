//! Native packed-half ALU formats, fused arithmetic and activation semantics.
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
        if let Some(value) =
            self.native_packed_half(&[(a, left), (b, right)], word.bits(77, 1) != 0)
        {
            self.write(destination, value, guard);
            return Ok(());
        }
        let mut values = Vec::new();
        for lane in 0..2 {
            let left = self.native_half_lane(left, a.swizzle, lane, a.absolute, a.negate);
            let right = self.native_half_lane(right, b.swizzle, lane, b.absolute, b.negate);
            let mut value = self.module.with_id(129, self.float_ty, &[left, right]);
            if word.bits(77, 1) != 0 {
                value = self.native_half_saturate(value);
            }
            values.push(value);
        }
        let pair = self.module.with_id(80, self.vec2, &values);
        let value = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        self.write(destination, value, guard);
        Ok(())
    }

    pub(super) fn native_half_fma(&mut self, word: Word, guard: Guard) -> Result<(), Error> {
        let relu = word.bits(79, 1) != 0;
        if word.bits(76, 1) != 0
            || word.bits(78, 1) != 0
            || word.bits(80, 1) != 0
            || word.bits(85, 1) != 0
            || word.bits(91, 1) != 0
            || (relu && word.bits(77, 1) != 0)
            || (!relu && word.bits(87, 4) != 0)
        {
            return Err(self.native_mode(word));
        }
        let a = crate::decode::half_source(word, 0).map_err(|()| self.native_mode(word))?;
        let b = crate::decode::half_source(word, 1).map_err(|()| self.native_mode(word))?;
        let c = crate::decode::half_source(word, 2).map_err(|()| self.native_mode(word))?;
        let a_bits = self.operand(a.value, false)?;
        let mut b_bits = self.operand(b.value, false)?;
        let c_bits = self.operand(c.value, false)?;
        if word.bits(86, 1) != 0 {
            if b.swizzle != 0 || b.absolute {
                return Err(self.native_mode(word));
            }
            let shift = self.uconst(16);
            let low = self.module.with_id(194, self.uint_ty, &[b_bits, shift]);
            let high = self.module.with_id(196, self.uint_ty, &[b_bits, shift]);
            let swapped = self.module.with_id(197, self.uint_ty, &[low, high]);
            let sign = self.uconst(0x8000);
            b_bits = self.module.with_id(198, self.uint_ty, &[swapped, sign]);
        }
        let packed = if let Some(value) = self.native_packed_half(
            &[(a, a_bits), (b, b_bits), (c, c_bits)],
            word.bits(77, 1) != 0,
        ) {
            value
        } else {
            let mut values = Vec::new();
            for lane in 0..2 {
                let a = self.native_half_lane(a_bits, a.swizzle, lane, a.absolute, a.negate);
                let b = self.native_half_lane(b_bits, b.swizzle, lane, b.absolute, b.negate);
                let c = self.native_half_lane(c_bits, c.swizzle, lane, c.absolute, c.negate);
                let mut value = self.module.ext(self.float_ty, self.glsl, 50, &[a, b, c]);
                if word.bits(77, 1) != 0 {
                    value = self.native_half_saturate(value);
                }
                values.push(value);
            }
            let pair = self.module.with_id(80, self.vec2, &values);
            self.module.ext(self.uint_ty, self.glsl, 58, &[pair])
        };
        let value = if relu {
            // The trailing predicate enables ReLU; it is not a predicate output.
            // ReLU acts on rounded binary16 lanes, preserving NaNs as canonical NaNs.
            let enabled = self.guard(Guard {
                slot: word.bits(87, 3) as u8,
                negate: word.bits(90, 1) != 0,
                uniform: false,
            });
            let clipped = self.native_half_relu(packed);
            self.module
                .with_id(169, self.uint_ty, &[enabled, clipped, packed])
        } else {
            packed
        };
        self.write(Dest::Reg(word.bits(16, 8) as u8), value, guard);
        Ok(())
    }

    fn native_half_saturate(&mut self, value: u32) -> u32 {
        let zero = self.fconst(0f32.to_bits());
        let one = self.fconst(1f32.to_bits());
        let value = self
            .module
            .ext(self.float_ty, self.glsl, 80, &[value, zero]);
        self.module.ext(self.float_ty, self.glsl, 79, &[value, one])
    }

    fn native_half_relu(&mut self, packed: u32) -> u32 {
        let mask = self.uconst(0xffff);
        let magnitude_mask = self.uconst(0x7fff);
        let infinity = self.uconst(0x7c00);
        let sign = self.uconst(0x8000);
        let mut result = self.zero;
        for lane in 0..2 {
            let shift = self.uconst(lane * 16);
            let bits = self.module.with_id(194, self.uint_ty, &[packed, shift]);
            let bits = self.module.with_id(199, self.uint_ty, &[bits, mask]);
            let magnitude = self
                .module
                .with_id(199, self.uint_ty, &[bits, magnitude_mask]);
            let nan = self
                .module
                .with_id(172, self.bool_ty, &[magnitude, infinity]);
            let negative = self.module.with_id(199, self.uint_ty, &[bits, sign]);
            let negative = self
                .module
                .with_id(171, self.bool_ty, &[negative, self.zero]);
            let clipped = self
                .module
                .with_id(169, self.uint_ty, &[negative, self.zero, bits]);
            let clipped = self
                .module
                .with_id(169, self.uint_ty, &[nan, magnitude_mask, clipped]);
            let clipped = self.module.with_id(196, self.uint_ty, &[clipped, shift]);
            result = self.module.with_id(197, self.uint_ty, &[result, clipped]);
        }
        result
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
