//! Directed binary32 multiplication without changing the entry point's rounding.
use super::*;
use crate::decode::MultiplyRound;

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
        let u = |g: &mut Self, op, a, b| g.module.with_id(op, g.uint_ty, &[a, b]);
        let predicate = |g: &mut Self, op, a, b| g.module.with_id(op, g.bool_ty, &[a, b]);
        let select =
            |g: &mut Self, cond, yes, no| g.module.with_id(169, g.uint_ty, &[cond, yes, no]);
        let wide = |g: &mut Self, op, a, b| g.module.with_id(op, wide_ty, &[a, b]);
        let a = self.float_operand_bits(a)?;
        let b = self.float_operand_bits(b)?;
        let sign_mask = self.uconst(0x8000_0000);
        let sign = u(self, 198, a, b);
        let sign = u(self, 199, sign, sign_mask);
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
            let abs = u(self, 199, bits, abs_mask);
            let exponent = u(self, 194, abs, e_shift);
            let subnormal = predicate(self, 170, exponent, zero);
            let fraction = u(self, 199, abs, fraction_mask);
            let implicit = if flush {
                hidden_bit // Discard all exponent-zero products below.
            } else {
                select(self, subnormal, zero, hidden_bit)
            };
            mantissas[i] = u(self, 197, fraction, implicit);
            exponents[i] = select(self, subnormal, one, exponent);
            zeros[i] = if flush {
                subnormal
            } else {
                predicate(self, 170, abs, zero)
            };
            specials[i] = predicate(self, 174, abs, inf);
            nans[i] = predicate(self, 172, abs, inf);
        }
        let is_zero = predicate(self, 166, zeros[0], zeros[1]);
        let special = predicate(self, 166, specials[0], specials[1]);
        let nan_input = predicate(self, 166, nans[0], nans[1]);
        let invalid_product = predicate(self, 167, special, is_zero);
        let nan = predicate(self, 166, nan_input, invalid_product);

        let ma = self.native_widen(mantissas[0]);
        let mb = self.native_widen(mantissas[1]);
        let product = wide(self, 132, ma, mb);
        let thirty_two = self.uconst(32);
        let high = wide(self, 194, product, thirty_two);
        let high = self.module.with_id(113, self.uint_ty, &[high]);
        let width = if flush {
            let bit_47 = self.uconst(1 << (47 - 32));
            let wide_product = predicate(self, 174, high, bit_47);
            let w47 = self.uconst(47);
            let w48 = self.uconst(48);
            select(self, wide_product, w48, w47)
        } else {
            let low = self.module.with_id(113, self.uint_ty, &[product]);
            let has_high = predicate(self, 171, high, zero);
            let msb_word = select(self, has_high, high, low);
            let top = self.module.ext(self.uint_ty, self.glsl, 75, &[msb_word]);
            let top_plus_one = u(self, 128, top, one);
            let extra = select(self, has_high, thirty_two, zero);
            u(self, 128, top_plus_one, extra)
        };

        // For biased e=max(raw_exponent,1), |a*b| = product * 2^(ea+eb-300).
        // Its normal biased exponent is ea+eb+width-174. Clamp that exponent to 1
        // when packing subnormals, whose quantum is 2^-149. Keeping the leading
        // bit in the significand lets an integer add carry into the exponent.
        let esum = u(self, 128, exponents[0], exponents[1]);
        let term = u(self, 128, esum, width);
        let threshold = self.uconst(175);
        let normal = predicate(self, 174, term, threshold);
        let offset = u(self, 130, term, threshold);
        let offset = select(self, normal, offset, zero);
        let truncating_ftz = flush && matches!(round, MultiplyRound::TowardZero);
        let shift = if truncating_ftz {
            let significand_width = self.uconst(24);
            u(self, 130, width, significand_width)
        } else {
            let subnormal_bias = self.uconst(151);
            let biased = u(self, 128, offset, subnormal_bias);
            let shift = u(self, 130, biased, esum);
            // Product has at most 48 bits. Clamping oversized shifts still
            // produces zero quotient and the correct nonzero remainder flag.
            let limit = self.uconst(63);
            self.module
                .ext(self.uint_ty, self.glsl, 38, &[shift, limit])
        };
        let quotient = wide(self, 194, product, shift);
        let truncated = self.module.with_id(113, self.uint_ty, &[quotient]);
        let away = match round {
            MultiplyRound::Down => Some(predicate(self, 171, sign, zero)),
            MultiplyRound::Up => Some(predicate(self, 170, sign, zero)),
            MultiplyRound::TowardZero => None,
        };
        let rounded = if let Some(away) = away {
            let restored = wide(self, 196, quotient, shift);
            let lost = predicate(self, 171, product, restored);
            let bump = predicate(self, 167, away, lost);
            let bump = select(self, bump, one, zero);
            u(self, 128, truncated, bump)
        } else {
            truncated
        };
        let biased = u(self, 196, offset, e_shift);
        let mut magnitude = u(self, 128, biased, rounded);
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
                predicate(self, 174, magnitude, hidden_bit)
            };
            magnitude = select(self, keep, magnitude, zero);
        }
        magnitude = select(self, is_zero, zero, magnitude);
        magnitude = select(self, special, inf, magnitude);
        if sat {
            let negative = predicate(self, 171, sign, zero);
            let to_zero = predicate(self, 166, negative, nan);
            let positive_one = self.uconst(0x3f80_0000);
            let clamped = self
                .module
                .ext(self.uint_ty, self.glsl, 38, &[magnitude, positive_one]);
            Ok(select(self, to_zero, zero, clamped))
        } else {
            let signed = u(self, 197, magnitude, sign);
            // Integer classification avoids host float-control assumptions for NaN.
            Ok(select(self, nan, abs_mask, signed))
        }
    }

    pub(super) fn float_operand_bits(&mut self, operand: Operand) -> Result<u32, Error> {
        // Apply source modifiers to bits, without a host operation that could
        // flush a denormal before the guest instruction's own FTZ decision.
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
            bits = self.module.with_id(199, self.uint_ty, &[bits, abs_mask]);
        }
        if operand.neg {
            let sign_mask = self.uconst(0x8000_0000);
            bits = self.module.with_id(198, self.uint_ty, &[bits, sign_mask]);
        }
        Ok(bits)
    }
}
