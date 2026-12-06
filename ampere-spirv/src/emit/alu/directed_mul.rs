//! Directed binary32 multiplication without changing the entry point's rounding.
use super::*;
use crate::decode::MultiplyRound;
use rspirv2::operand::IdRef;

impl Gen {
    pub(super) fn directed_fmul(
        &mut self,
        a: Operand,
        b: Operand,
        round: MultiplyRound,
        flush: bool,
        sat: bool,
    ) -> Result<u32, Error> {
        let wide_ty = self.native.as_ref().ok_or(Error::Control)?.uint64;
        let select = |g: &mut Self, cond, yes, no| g.module.select(g.uint_ty, cond, yes, no);
        let a = self.float_operand_bits(a)?;
        let b = self.float_operand_bits(b)?;
        let sign_mask = self.uconst(0x8000_0000);
        let sign = spv_binary!(self.module, OpBitwiseXor, self.uint_ty, a, b);
        let sign = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, sign, sign_mask);
        let abs_mask = self.uconst(0x7fff_ffff);
        let hidden_bit = self.uconst(0x0080_0000);
        let fraction_mask = self.uconst(0x007f_ffff);
        let e_shift = self.uconst(23);
        let inf = self.uconst(0x7f80_0000);
        let zero = self.zero;
        let one = self.one;

        let mut mantissas = [0; 2];
        let mut exponents = [0; 2];
        let mut zeros = [0; 2];
        let mut specials = [0; 2];
        let mut nans = [0; 2];
        for (i, bits) in [a, b].into_iter().enumerate() {
            let abs = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, abs_mask);
            let exponent = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, abs, e_shift);
            let subnormal = spv_binary!(self.module, OpIEqual, self.bool_ty, exponent, zero);
            let fraction = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, abs, fraction_mask);
            let implicit = if flush {
                hidden_bit // Discard all exponent-zero products below.
            } else {
                select(self, subnormal, zero, hidden_bit)
            };
            mantissas[i] = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, fraction, implicit);
            exponents[i] = select(self, subnormal, one, exponent);
            zeros[i] = if flush {
                subnormal
            } else {
                spv_binary!(self.module, OpIEqual, self.bool_ty, abs, zero)
            };
            specials[i] = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, abs, inf);
            nans[i] = spv_binary!(self.module, OpUGreaterThan, self.bool_ty, abs, inf);
        }
        let is_zero = spv_binary!(self.module, OpLogicalOr, self.bool_ty, zeros[0], zeros[1]);
        let special = spv_binary!(
            self.module,
            OpLogicalOr,
            self.bool_ty,
            specials[0],
            specials[1]
        );
        let nan_input = spv_binary!(self.module, OpLogicalOr, self.bool_ty, nans[0], nans[1]);
        let invalid_product =
            spv_binary!(self.module, OpLogicalAnd, self.bool_ty, special, is_zero);
        let nan = spv_binary!(
            self.module,
            OpLogicalOr,
            self.bool_ty,
            nan_input,
            invalid_product
        );

        let truncating_ftz = flush && matches!(round, MultiplyRound::TowardZero);
        let (width, normal, offset, rounded) = if truncating_ftz {
            // Pure 32-bit exact path for FMUL.FTZ.RZ (100% of observed directed FMULs):
            // `ma, mb ∈ [2^23, 2^24 - 1]` -> `product ∈ [2^46, 2^48 - 1]`.
            // `OpUMulExtended` returns `(lo, hi)` without any 64-bit `OpIMul` or 64-bit shifts.
            let mul = spv_binary!(
                self.module,
                OpUMulExtended,
                self.pair_ty,
                mantissas[0],
                mantissas[1]
            );
            let lo = self.module.extract(self.uint_ty, mul, 0);
            let hi = self.module.extract(self.uint_ty, mul, 1);
            let bit_47 = self.uconst(1 << (47 - 32));
            let wide_product =
                spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, hi, bit_47);
            let w47 = self.uconst(47);
            let w48 = self.uconst(48);
            let width = select(self, wide_product, w48, w47);
            let esum = spv_binary!(
                self.module,
                OpIAdd,
                self.uint_ty,
                exponents[0],
                exponents[1]
            );
            let term = spv_binary!(self.module, OpIAdd, self.uint_ty, esum, width);
            let threshold = self.uconst(175);
            let normal = spv_binary!(
                self.module,
                OpUGreaterThanEqual,
                self.bool_ty,
                term,
                threshold
            );
            let offset = spv_binary!(self.module, OpISub, self.uint_ty, term, threshold);
            let offset = select(self, normal, offset, zero);
            // `width == 48` -> shift right 24: `(hi << 8) | (lo >> 24)`
            // `width == 47` -> shift right 23: `(hi << 9) | (lo >> 23)`
            let s8 = self.uconst(8);
            let s24 = self.uconst(24);
            let s9 = self.uconst(9);
            let hi48 = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, hi, s8);
            let lo48 = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, lo, s24);
            let q48 = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, hi48, lo48);
            let hi47 = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, hi, s9);
            let lo47 = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, lo, e_shift);
            let q47 = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, hi47, lo47);
            let truncated = select(self, wide_product, q48, q47);
            (width, normal, offset, truncated)
        } else {
            let ma = self.native_widen(mantissas[0]);
            let mb = self.native_widen(mantissas[1]);
            let product = spv_binary!(self.module, OpIMul, wide_ty, ma, mb);
            let thirty_two = self.uconst(32);
            let high = spv_shift!(
                self.module,
                OpShiftRightLogical,
                wide_ty,
                product,
                thirty_two
            );
            let high = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(high));
            let width = if flush {
                let bit_47 = self.uconst(1 << (47 - 32));
                let wide_product =
                    spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, high, bit_47);
                let w47 = self.uconst(47);
                let w48 = self.uconst(48);
                select(self, wide_product, w48, w47)
            } else {
                let low = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(product));
                let has_high = spv_binary!(self.module, OpINotEqual, self.bool_ty, high, zero);
                let msb_word = select(self, has_high, high, low);
                let top = self.module.ext(self.uint_ty, self.glsl, 75, &[msb_word]);
                let top_plus_one = spv_binary!(self.module, OpIAdd, self.uint_ty, top, one);
                let extra = select(self, has_high, thirty_two, zero);
                spv_binary!(self.module, OpIAdd, self.uint_ty, top_plus_one, extra)
            };

            // For biased e=max(raw_exponent,1), |a*b| = product * 2^(ea+eb-300).
            // Its normal biased exponent is ea+eb+width-174. Clamp that exponent to 1
            // when packing subnormals, whose quantum is 2^-149. Keeping the leading
            // bit in the significand lets an integer add carry into the exponent.
            let esum = spv_binary!(
                self.module,
                OpIAdd,
                self.uint_ty,
                exponents[0],
                exponents[1]
            );
            let term = spv_binary!(self.module, OpIAdd, self.uint_ty, esum, width);
            let threshold = self.uconst(175);
            let normal = spv_binary!(
                self.module,
                OpUGreaterThanEqual,
                self.bool_ty,
                term,
                threshold
            );
            let offset = spv_binary!(self.module, OpISub, self.uint_ty, term, threshold);
            let offset = select(self, normal, offset, zero);
            let subnormal_bias = self.uconst(151);
            let biased = spv_binary!(self.module, OpIAdd, self.uint_ty, offset, subnormal_bias);
            let shift = spv_binary!(self.module, OpISub, self.uint_ty, biased, esum);
            // Product has at most 48 bits. Clamping oversized shifts still
            // produces zero quotient and the correct nonzero remainder flag.
            let limit = self.uconst(63);
            let shift = self
                .module
                .ext(self.uint_ty, self.glsl, 38, &[shift, limit]);
            let quotient = spv_shift!(self.module, OpShiftRightLogical, wide_ty, product, shift);
            let truncated = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(quotient));
            let away = match round {
                MultiplyRound::Down => Some(spv_binary!(
                    self.module,
                    OpINotEqual,
                    self.bool_ty,
                    sign,
                    zero
                )),
                MultiplyRound::Up => {
                    Some(spv_binary!(self.module, OpIEqual, self.bool_ty, sign, zero))
                }
                MultiplyRound::TowardZero => None,
            };
            let rounded = if let Some(away) = away {
                let restored =
                    spv_shift!(self.module, OpShiftLeftLogical, wide_ty, quotient, shift);
                let lost = spv_binary!(self.module, OpINotEqual, self.bool_ty, product, restored);
                let bump = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, away, lost);
                let bump = select(self, bump, one, zero);
                spv_binary!(self.module, OpIAdd, self.uint_ty, truncated, bump)
            } else {
                truncated
            };
            (width, normal, offset, rounded)
        };
        let _ = width;
        let away = match round {
            MultiplyRound::Down => Some(spv_binary!(
                self.module,
                OpINotEqual,
                self.bool_ty,
                sign,
                zero
            )),
            MultiplyRound::Up => Some(spv_binary!(self.module, OpIEqual, self.bool_ty, sign, zero)),
            MultiplyRound::TowardZero => None,
        };
        let biased = spv_shift!(
            self.module,
            OpShiftLeftLogical,
            self.uint_ty,
            offset,
            e_shift
        );
        let mut magnitude = spv_binary!(self.module, OpIAdd, self.uint_ty, biased, rounded);
        let max_finite = self.uconst(0x7f7f_ffff);
        let limit = if let Some(away) = away {
            select(self, away, inf, max_finite)
        } else {
            max_finite
        };
        magnitude = self
            .module
            .ext(self.uint_ty, self.glsl, 38, &[magnitude, limit]);
        if flush {
            let keep = if truncating_ftz {
                normal
            } else {
                spv_binary!(
                    self.module,
                    OpUGreaterThanEqual,
                    self.bool_ty,
                    magnitude,
                    hidden_bit
                )
            };
            magnitude = select(self, keep, magnitude, zero);
        }
        magnitude = select(self, is_zero, zero, magnitude);
        magnitude = select(self, special, inf, magnitude);
        if sat {
            let negative = spv_binary!(self.module, OpINotEqual, self.bool_ty, sign, zero);
            let to_zero = spv_binary!(self.module, OpLogicalOr, self.bool_ty, negative, nan);
            let positive_one = self.uconst(0x3f80_0000);
            let clamped = self
                .module
                .ext(self.uint_ty, self.glsl, 38, &[magnitude, positive_one]);
            Ok(select(self, to_zero, zero, clamped))
        } else {
            let signed = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, magnitude, sign);
            // Integer classification avoids host float-control assumptions for NaN.
            Ok(select(self, nan, abs_mask, signed))
        }
    }

    pub(super) fn float_operand_bits(&mut self, operand: Operand) -> Result<u32, Error> {
        // Apply source modifiers to bits, without a host operation that could
        // flush a denormal before the guest instruction's own FTZ decision.
        match operand.val {
            Val::Imm(mut bits) => {
                if operand.abs {
                    bits &= 0x7fff_ffff;
                }
                if operand.neg {
                    bits ^= 0x8000_0000;
                }
                return Ok(self.uconst(bits));
            }
            Val::Reg(255) => {
                return Ok(if operand.neg {
                    self.uconst(0x8000_0000)
                } else {
                    self.zero
                });
            }
            Val::Ur(reg) if reg >= 63 => {
                return Ok(if operand.neg {
                    self.uconst(0x8000_0000)
                } else {
                    self.zero
                });
            }
            _ => {}
        }
        let mut bits = self.operand(
            Operand {
                abs: false,
                neg: false,
                ..operand
            },
            false,
        )?;
        if operand.abs {
            let abs_mask = self.uconst(0x7fff_ffff);
            bits = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, abs_mask);
        }
        if operand.neg {
            let sign_mask = self.uconst(0x8000_0000);
            bits = spv_binary!(self.module, OpBitwiseXor, self.uint_ty, bits, sign_mask);
        }
        Ok(bits)
    }
}
