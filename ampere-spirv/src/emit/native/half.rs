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
        if let Some(value) = self.native_packed_half(
            packed_half::Operation::Add,
            &[(a, left), (b, right)],
            word.bits(77, 1) != 0,
        ) {
            self.write(destination, value, guard);
            return Ok(());
        }
        let mut values = Vec::new();
        for lane in 0..2 {
            let left = self.native_half_lane(left, a.swizzle, lane, a.absolute, a.negate);
            let right = self.native_half_lane(right, b.swizzle, lane, b.absolute, b.negate);
            let mut value = spv_binary!(self.module, OpFAdd, self.float_ty, left, right);
            if word.bits(77, 1) != 0 {
                value = self.native_half_saturate(value);
            }
            values.push(value);
        }
        let pair = self.module.construct(self.vec2, &values);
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
            let low = spv_shift!(
                self.module,
                OpShiftRightLogical,
                self.uint_ty,
                b_bits,
                shift
            );
            let high = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, b_bits, shift);
            let swapped = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, low, high);
            let sign = self.uconst(0x8000);
            b_bits = spv_binary!(self.module, OpBitwiseXor, self.uint_ty, swapped, sign);
        }
        let packed = if let Some(value) = self.native_packed_half(
            packed_half::Operation::Fma,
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
            let pair = self.module.construct(self.vec2, &values);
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
            self.module.select(self.uint_ty, enabled, clipped, packed)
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
            let bits = spv_shift!(
                self.module,
                OpShiftRightLogical,
                self.uint_ty,
                packed,
                shift
            );
            let bits = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, mask);
            let magnitude = spv_binary!(
                self.module,
                OpBitwiseAnd,
                self.uint_ty,
                bits,
                magnitude_mask
            );
            let nan = spv_binary!(
                self.module,
                OpUGreaterThan,
                self.bool_ty,
                magnitude,
                infinity
            );
            let negative = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, sign);
            let negative = spv_binary!(self.module, OpINotEqual, self.bool_ty, negative, self.zero);
            let clipped = self.module.select(self.uint_ty, negative, self.zero, bits);
            let clipped = self
                .module
                .select(self.uint_ty, nan, magnitude_mask, clipped);
            let clipped = spv_shift!(
                self.module,
                OpShiftLeftLogical,
                self.uint_ty,
                clipped,
                shift
            );
            result = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, result, clipped);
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
            output.push(self.module.select(self.float_ty, condition, min, max));
        }
        let pair = self.module.construct(self.vec2, &output);
        let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        self.write(Dest::Reg(word.bits(16, 8) as u8), packed, guard);
        Ok(())
    }

    /// Packed-half predicate compare. `0x234` is a register, `0x434` an immediate
    /// pair, and `0x634` a constant buffer with the register form's B swizzle.
    pub(super) fn native_half_setp(&mut self, word: Word) -> Result<(), Error> {
        let opcode = word.opcode();
        let combine = word.bits(69, 2);
        if combine > 2 || word.bits(91, 1) != 0 {
            return Err(self.native_mode(word));
        }
        if opcode != 0x434 && word.bits(64, 5) != 0 {
            return Err(self.native_mode(word));
        }
        if opcode == 0x234 && word.word(1) & 0x0fff_ff00 != 0 {
            return Err(self.native_mode(word));
        }
        let a = crate::decode::half_source(word, 0).map_err(|()| self.native_mode(word))?;
        let b = if opcode == 0x434 {
            crate::decode::HalfSource {
                value: Operand {
                    val: Val::Imm(word.word(1)),
                    abs: false,
                    neg: false,
                },
                swizzle: 0,
                absolute: false,
                negate: false,
            }
        } else if opcode == 0x634 {
            crate::decode::HalfSource {
                value: Operand {
                    val: crate::decode::cbuf(word).map_err(|()| self.native_mode(word))?,
                    abs: false,
                    neg: false,
                },
                swizzle: word.bits(60, 2),
                absolute: word.bits(62, 1) != 0,
                negate: word.bits(63, 1) != 0,
            }
        } else {
            crate::decode::half_source(word, 1).map_err(|()| self.native_mode(word))?
        };
        let left_bits = self.operand(a.value, false)?;
        let right_bits = self.operand(b.value, false)?;
        let ftz = word.bits(80, 1) != 0;
        let code = word.bits(76, 4);
        let mut lanes = [self.false_id; 2];
        for lane in 0..2 {
            let left = self.half_setp_lane(left_bits, a, lane, ftz);
            let right = self.half_setp_lane(right_bits, b, lane, ftz);
            lanes[lane] = self.float_comparison_values(code, left, right);
        }
        let (first, second) = if word.bits(71, 1) != 0 {
            let both = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, lanes[0], lanes[1]);
            let complement = spv_unary!(self.module, OpLogicalNot, self.bool_ty, both);
            (both, complement)
        } else {
            (lanes[0], lanes[1])
        };
        let input = self.guard(Guard {
            slot: word.bits(87, 3) as u8,
            negate: word.bits(90, 1) != 0,
            uniform: false,
        });
        for (target, bit) in [(word.bits(81, 3), first), (word.bits(84, 3), second)] {
            if target == 7 {
                continue;
            }
            let value = self.combine_float_predicate(combine, bit, input);
            self.store(self.preds[target as usize], value);
        }
        Ok(())
    }

    fn half_setp_lane(
        &mut self,
        packed: u32,
        source: crate::decode::HalfSource,
        lane: usize,
        ftz: bool,
    ) -> u32 {
        let value =
            self.native_half_lane(packed, source.swizzle, lane, source.absolute, source.negate);
        if !ftz {
            return value;
        }
        self.native_half_flush(value, source.swizzle == 1)
    }

    fn native_half_flush(&mut self, value: u32, scalar_f32: bool) -> u32 {
        if scalar_f32 {
            let bits = self.bitcast(self.uint_ty, value);
            let flushed = self.native_flush_float(bits);
            return self.bitcast(self.float_ty, flushed);
        }
        // A denormal binary16 is below the smallest normal binary16, 2^-14.
        let limit = self.fconst(0x3880_0000);
        let magnitude = self.module.ext(self.float_ty, self.glsl, 4, &[value]);
        let tiny = spv_binary!(self.module, OpFOrdLessThan, self.bool_ty, magnitude, limit);
        let bits = self.bitcast(self.uint_ty, value);
        let sign = self.uconst(0x8000_0000);
        let signed_zero = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, sign);
        let signed_zero = self.bitcast(self.float_ty, signed_zero);
        self.module.select(self.float_ty, tiny, signed_zero, value)
    }
}

// HMUL2 source forms, lane modifiers and saturation before half rounding.
impl Gen {
    pub(super) fn native_half_mul(&mut self, word: Word, guard: Guard) -> Result<(), Error> {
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
