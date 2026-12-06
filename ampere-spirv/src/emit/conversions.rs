//! Defined scalar conversion rounding, subfields and exceptional values.
use super::*;
use crate::decode::{ConversionRound, FloatToInt, IntToFloat};
use rspirv2::operand::IdRef;

impl Gen {
    pub(super) fn float_to_int(
        &mut self,
        source: Operand,
        format: FloatToInt,
    ) -> Result<u32, Error> {
        let mut bits = self.operand(
            Operand {
                abs: false,
                neg: false,
                ..source
            },
            false,
        )?;
        if let Some(high) = format.half_high {
            let halves = self.unpack(bits);
            bits = self.bitcast(self.uint_ty, if high { halves.1 } else { halves.0 });
        }
        if source.abs {
            let mask = self.uconst(0x7fff_ffff);
            bits = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, mask);
        }
        if source.neg {
            let sign = self.uconst(0x8000_0000);
            bits = spv_binary!(self.module, OpBitwiseXor, self.uint_ty, bits, sign);
        }
        if format.flush
            && !self.uses_declared_flush()
            && matches!(
                format.rounding,
                ConversionRound::Floor | ConversionRound::Ceil
            )
        {
            let mask = self.uconst(0x7fff_ffff);
            let magnitude = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, mask);
            let normal = self.uconst(0x0080_0000);
            let subnormal = spv_binary!(self.module, OpULessThan, self.bool_ty, magnitude, normal);
            let sign = self.uconst(0x8000_0000);
            let zero = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, sign);
            bits = self.module.select(self.uint_ty, subnormal, zero, bits);
        }
        let value = self.bitcast(self.float_ty, bits);
        let nan = spv_result!(self.module, OpIsNan, self.bool_ty, x: IdRef::from(value));
        let zero = self.fconst(0);
        let value = self.module.select(self.float_ty, nan, zero, value);
        let round = match format.rounding {
            ConversionRound::NearestEven => 2,
            ConversionRound::Floor => 8,
            ConversionRound::Ceil => 9,
            ConversionRound::Trunc => 3,
        };
        let mut rounded = self.module.ext(self.float_ty, self.glsl, round, &[value]);
        if !format.flush
            && matches!(
                format.rounding,
                ConversionRound::Floor | ConversionRound::Ceil
            )
        {
            // Do not let the host's default denormal mode erase a non-FTZ
            // source before directed rounding can produce +/-1.
            let mask = self.uconst(0x7fff_ffff);
            let magnitude = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, mask);
            let minimum = self.uconst(0x0080_0000);
            let tiny = spv_binary!(self.module, OpULessThan, self.bool_ty, magnitude, minimum);
            let nonzero = spv_binary!(self.module, OpINotEqual, self.bool_ty, magnitude, self.zero);
            let tiny = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, tiny, nonzero);
            let sign_bit = self.uconst(0x8000_0000);
            let sign = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, sign_bit);
            let negative = spv_binary!(self.module, OpINotEqual, self.bool_ty, sign, self.zero);
            let unit = if matches!(format.rounding, ConversionRound::Floor) {
                let minus_one = self.fconst(0xbf80_0000);
                self.module.select(self.float_ty, negative, minus_one, zero)
            } else {
                let one = self.fconst(0x3f80_0000);
                self.module.select(self.float_ty, negative, zero, one)
            };
            rounded = self.module.select(self.float_ty, tiny, unit, rounded);
        }
        let width = u32::from(format.width);
        let (minimum, maximum, end, top) = if width == 32 {
            if format.signed {
                (0xcf00_0000, 0x4eff_ffff, 0x4f00_0000, 0x7fff_ffff)
            } else {
                (0, 0x4f7f_ffff, 0x4f80_0000, u32::MAX)
            }
        } else if format.signed {
            let end = 1i32 << (width - 1);
            ((-end as f32).to_bits(), ((end - 1) as f32).to_bits(), 0, 0)
        } else {
            (0, (((1u32 << width) - 1) as f32).to_bits(), 0, 0)
        };
        let low = self.fconst(minimum);
        let high = self.fconst(maximum);
        let raised = self
            .module
            .ext(self.float_ty, self.glsl, 40, &[rounded, low]);
        let clamped = self
            .module
            .ext(self.float_ty, self.glsl, 37, &[raised, high]);
        let converted = if format.signed {
            spv_result!(self.module, OpConvertFToS, self.int_ty, float_value: IdRef::from(clamped))
        } else {
            spv_result!(self.module, OpConvertFToU, self.uint_ty, float_value: IdRef::from(clamped))
        };
        let mut result = if format.signed {
            self.bitcast(self.uint_ty, converted)
        } else {
            converted
        };
        if width == 32 {
            // INT_MAX/UINT_MAX round upward in F32. Convert only a safe F32
            // below the endpoint, then restore the saturated integer by mask.
            let end = self.fconst(end);
            let overflow = spv_binary!(
                self.module,
                OpFOrdGreaterThanEqual,
                self.bool_ty,
                rounded,
                end
            );
            let top = self.uconst(top);
            result = self.module.select(self.uint_ty, overflow, top, result);
        }
        Ok(result)
    }

    pub(super) fn int_to_float(
        &mut self,
        source: Operand,
        format: IntToFloat,
    ) -> Result<u32, Error> {
        let mut bits = self.operand(source, false)?;
        if format.width < 32 {
            let offset = self.uconst(u32::from(format.shift));
            let width = self.uconst(u32::from(format.width));
            bits = if format.signed {
                let signed = self.bitcast(self.int_ty, bits);
                let value = spv_result!(self.module, OpBitFieldSExtract, self.int_ty, base: IdRef::from(signed), offset: IdRef::from(offset), count: IdRef::from(width));
                self.bitcast(self.uint_ty, value)
            } else {
                spv_result!(self.module, OpBitFieldUExtract, self.uint_ty, base: IdRef::from(bits), offset: IdRef::from(offset), count: IdRef::from(width))
            };
        }
        // Standard F32 round-to-nearest-even matches hardware OpConvertSToF /
        // OpConvertUToF (`v_cvt_f32_i32` / `v_cvt_f32_u32`) bit-for-bit across
        // all 32-bit signed and unsigned inputs.
        if !format.half && matches!(format.rounding, ConversionRound::NearestEven) {
            let value = if format.signed {
                let signed = self.bitcast(self.int_ty, bits);
                spv_result!(self.module, OpConvertSToF, self.float_ty, signed_value: IdRef::from(signed))
            } else {
                spv_result!(self.module, OpConvertUToF, self.float_ty, unsigned_value: IdRef::from(bits))
            };
            return Ok(self.bitcast(self.uint_ty, value));
        }
        let sign_bit = self.uconst(0x8000_0000);
        let sign = if format.signed {
            spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, sign_bit)
        } else {
            self.zero
        };
        let negative = spv_binary!(self.module, OpINotEqual, self.bool_ty, sign, self.zero);
        let negated = spv_binary!(self.module, OpISub, self.uint_ty, self.zero, bits);
        let magnitude = self.module.select(self.uint_ty, negative, negated, bits);
        let value = self.integer_float_bits(magnitude, negative, format);
        let sign = if format.half {
            let sixteen = self.uconst(16);
            spv_shift!(
                self.module,
                OpShiftRightLogical,
                self.uint_ty,
                sign,
                sixteen
            )
        } else {
            sign
        };
        Ok(spv_binary!(
            self.module,
            OpBitwiseOr,
            self.uint_ty,
            value,
            sign
        ))
    }

    fn integer_float_bits(&mut self, magnitude: u32, negative: u32, format: IntToFloat) -> u32 {
        let one = self.uconst(1);
        let safe = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, magnitude, one);
        let msb = self.module.ext(self.uint_ty, self.glsl, 75, &[safe]);
        let precision = if format.half { 10 } else { 23 };
        let precision_id = self.uconst(precision);
        let above = self
            .module
            .ext(self.uint_ty, self.glsl, 41, &[msb, precision_id]);
        let below = self
            .module
            .ext(self.uint_ty, self.glsl, 38, &[msb, precision_id]);
        let right = spv_binary!(self.module, OpISub, self.uint_ty, above, precision_id);
        let left = spv_binary!(self.module, OpISub, self.uint_ty, precision_id, below);
        let retained = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            magnitude,
            right
        );
        let aligned = spv_shift!(
            self.module,
            OpShiftLeftLogical,
            self.uint_ty,
            retained,
            left
        );
        let fraction_mask = self.uconst((1 << precision) - 1);
        let fraction = spv_binary!(
            self.module,
            OpBitwiseAnd,
            self.uint_ty,
            aligned,
            fraction_mask
        );
        let bias = self.uconst(if format.half { 15 } else { 127 });
        let exponent = spv_binary!(self.module, OpIAdd, self.uint_ty, msb, bias);
        let exponent = spv_shift!(
            self.module,
            OpShiftLeftLogical,
            self.uint_ty,
            exponent,
            precision_id
        );
        let base = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, exponent, fraction);
        let power = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, one, right);
        let lost_mask = spv_binary!(self.module, OpISub, self.uint_ty, power, one);
        let lost = spv_binary!(
            self.module,
            OpBitwiseAnd,
            self.uint_ty,
            magnitude,
            lost_mask
        );
        let inexact = spv_binary!(self.module, OpINotEqual, self.bool_ty, lost, self.zero);
        let increment = match format.rounding {
            ConversionRound::Trunc => self.false_id,
            ConversionRound::Floor => {
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, negative, inexact)
            }
            ConversionRound::Ceil => {
                let positive = spv_unary!(self.module, OpLogicalNot, self.bool_ty, negative);
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, positive, inexact)
            }
            ConversionRound::NearestEven => {
                let half = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, power, one);
                let more = spv_binary!(self.module, OpUGreaterThan, self.bool_ty, lost, half);
                let tie = spv_binary!(self.module, OpIEqual, self.bool_ty, lost, half);
                let odd = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, retained, one);
                let odd = spv_binary!(self.module, OpINotEqual, self.bool_ty, odd, self.zero);
                let tie = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, tie, odd);
                let up = spv_binary!(self.module, OpLogicalOr, self.bool_ty, more, tie);
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, up, inexact)
            }
        };
        let increment = self.module.select(self.uint_ty, increment, one, self.zero);
        let mut bits = spv_binary!(self.module, OpIAdd, self.uint_ty, base, increment);
        if format.half {
            let infinity = self.uconst(0x7c00);
            let overflow = spv_binary!(
                self.module,
                OpUGreaterThanEqual,
                self.bool_ty,
                bits,
                infinity
            );
            let to_infinity = match format.rounding {
                ConversionRound::NearestEven => self.true_id,
                ConversionRound::Trunc => self.false_id,
                ConversionRound::Floor => negative,
                ConversionRound::Ceil => {
                    spv_unary!(self.module, OpLogicalNot, self.bool_ty, negative)
                }
            };
            let maximum = self.uconst(0x7bff);
            let limit = self
                .module
                .select(self.uint_ty, to_infinity, infinity, maximum);
            bits = self.module.select(self.uint_ty, overflow, limit, bits);
        }
        let nonzero = spv_binary!(self.module, OpINotEqual, self.bool_ty, magnitude, self.zero);
        self.module.select(self.uint_ty, nonzero, bits, self.zero)
    }
}
