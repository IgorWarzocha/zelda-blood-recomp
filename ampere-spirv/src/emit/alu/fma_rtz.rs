//! FFMA.RZ with one integer rounding, shared by every reached site.
//! The finite-value and cancellation proof is retained with the PR evidence.
use super::*;

impl Gen {
    pub(super) fn fma_rtz(&mut self, a: Operand, b: Operand, c: Operand) -> Result<u32, Error> {
        self.native.as_ref().ok_or(Error::Control)?;
        let a = self.float_operand_bits(a)?;
        let b = self.float_operand_bits(b)?;
        let c = self.float_operand_bits(c)?;
        let (function, _) = if let Some(helper) = self.fma_rtz_helper {
            helper
        } else {
            let helper = (
                self.module.id(),
                self.module
                    .type_function_params(self.uint_ty, &[self.uint_ty; 3]),
            );
            self.fma_rtz_helper = Some(helper);
            helper
        };
        Ok(self.module.with_id(57, self.uint_ty, &[function, a, b, c]))
    }

    pub(in crate::emit) fn fma_rtz_emit(&mut self) {
        let Some((function, signature)) = self.fma_rtz_helper else {
            return;
        };
        // DontInline also keeps the native optimiser from cloning this graph.
        // Only parameters and module constants are used: no entry-local SSA.
        self.module
            .function_control(function, self.uint_ty, signature, 2);
        let args = [0; 3].map(|_| self.module.with_id(55, self.uint_ty, &[]));
        self.module.label();
        let result = self.fma_rtz_value(args);
        self.module.code(254, &[result]);
        self.module.function_end();
    }

    fn fma_rtz_value(&mut self, args: [u32; 3]) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        let u = |g: &mut Self, op, a, b| g.module.with_id(op, g.uint_ty, &[a, b]);
        let wide = |g: &mut Self, op, a, b| g.module.with_id(op, ty, &[a, b]);
        let pred = |g: &mut Self, op, a, b| g.module.with_id(op, g.bool_ty, &[a, b]);
        let select =
            |g: &mut Self, cond, yes, no| g.module.with_id(169, g.uint_ty, &[cond, yes, no]);
        let select64 = |g: &mut Self, cond, yes, no| g.module.with_id(169, ty, &[cond, yes, no]);
        let zero = self.zero;
        let one = self.one;
        let zero64 = self.native_u64(0);
        let sign_mask = self.uconst(0x8000_0000);
        let abs_mask = self.uconst(0x7fff_ffff);
        let hidden = self.uconst(0x0080_0000);
        let fraction_mask = self.uconst(0x007f_ffff);
        let inf = self.uconst(0x7f80_0000);
        let shift23 = self.uconst(23);
        let bit62 = self.uconst(62);
        let limit63 = self.uconst(63);
        let mut signs = [0; 3];
        let mut mantissas = [0; 3];
        let mut exponents = [0; 3];
        let mut zeros = [0; 3];
        let mut infinities = [0; 3];
        let mut nans = [0; 3];
        for (i, bits) in args.into_iter().enumerate() {
            signs[i] = u(self, 199, bits, sign_mask);
            let abs = u(self, 199, bits, abs_mask);
            let exponent = u(self, 194, abs, shift23);
            let subnormal = pred(self, 170, exponent, zero);
            let fraction = u(self, 199, abs, fraction_mask);
            let implicit = select(self, subnormal, zero, hidden);
            mantissas[i] = u(self, 197, fraction, implicit);
            exponents[i] = select(self, subnormal, one, exponent);
            zeros[i] = pred(self, 170, abs, zero);
            infinities[i] = pred(self, 170, abs, inf);
            nans[i] = pred(self, 172, abs, inf);
        }

        // Finite input x = mantissa * 2^(max(raw_exponent, 1) - 150).
        // The exact product has at most 48 bits. Normalise each term to bit 62
        // and store its top exponent plus 300, keeping all exponents unsigned.
        let ma = self.native_widen(mantissas[0]);
        let mb = self.native_widen(mantissas[1]);
        let product = wide(self, 132, ma, mb);
        let addend = self.native_widen(mantissas[2]);
        let ptop = self.fma_rtz_top(product);
        let ctop = self.fma_rtz_top(addend);
        let pshift = u(self, 130, bit62, ptop);
        let cshift = u(self, 130, bit62, ctop);
        let p = wide(self, 196, product, pshift);
        let c = wide(self, 196, addend, cshift);
        let esum = u(self, 128, exponents[0], exponents[1]);
        let ep = u(self, 128, esum, ptop);
        let ec = u(self, 128, exponents[2], ctop);
        let bias150 = self.uconst(150);
        let ec = u(self, 128, ec, bias150);
        let product_zero = pred(self, 166, zeros[0], zeros[1]);
        let ep = select(self, product_zero, zero, ep);
        let ec = select(self, zeros[2], zero, ec);
        let p_exponent_larger = pred(self, 174, ep, ec);
        let exponent = select(self, p_exponent_larger, ep, ec);
        let pshift = u(self, 130, exponent, ep);
        let cshift = u(self, 130, exponent, ec);
        let p = self.fma_rtz_shift_jam(p, pshift);
        let c = self.fma_rtz_shift_jam(c, cshift);

        // Cancellation at equal/adjacent exponents is exact: both normalised
        // integers have at least 15 trailing zeros before alignment. If a
        // distant term loses bits, the final sum/difference is odd. Its error
        // is strictly <1, so it cannot cross a boundary that is a multiple of
        // 2^38 or coarser: the nonzero integer distance may be exactly one.
        let product_sign = u(self, 198, signs[0], signs[1]);
        let same_sign = pred(self, 170, product_sign, signs[2]);
        let p_larger = pred(self, 174, p, c);
        let sum = wide(self, 128, p, c);
        let p_minus_c = wide(self, 130, p, c);
        let c_minus_p = wide(self, 130, c, p);
        let difference = select64(self, p_larger, p_minus_c, c_minus_p);
        let magnitude = select64(self, same_sign, sum, difference);
        let sign = select(self, p_larger, product_sign, signs[2]);
        let sign = select(self, same_sign, product_sign, sign);
        let is_zero = pred(self, 170, magnitude, zero64);
        let zero_sign = select(self, same_sign, product_sign, zero);
        let sign = select(self, is_zero, zero_sign, sign);

        // magnitude * 2^(exponent - 362). Normal biased exponent is
        // exponent + top - 235. Subnormals use the fixed 2^-149 quantum.
        let top = self.fma_rtz_top(magnitude);
        let term = u(self, 128, exponent, top);
        let threshold = self.uconst(236);
        let normal = pred(self, 174, term, threshold);
        let offset = u(self, 130, term, threshold);
        let offset = select(self, normal, offset, zero);
        let bias213 = self.uconst(213);
        let quantum = u(self, 128, offset, bias213);
        let right = pred(self, 174, quantum, exponent);
        let right_shift = u(self, 130, quantum, exponent);
        let left_shift = u(self, 130, exponent, quantum);
        let right_shift = select(self, right, right_shift, zero);
        let left_shift = select(self, right, zero, left_shift);
        let beyond = pred(self, 172, right_shift, limit63);
        let rshift = self
            .module
            .ext(self.uint_ty, self.glsl, 38, &[right_shift, limit63]);
        let lshift = self
            .module
            .ext(self.uint_ty, self.glsl, 38, &[left_shift, limit63]);
        let quotient = wide(self, 194, magnitude, rshift);
        let quotient = select64(self, beyond, zero64, quotient);
        let quotient = wide(self, 196, quotient, lshift);
        let significand = self.module.with_id(113, self.uint_ty, &[quotient]);
        let biased = u(self, 196, offset, shift23);
        let packed = u(self, 128, biased, significand);
        let max_finite = self.uconst(0x7f7f_ffff);
        let packed = self
            .module
            .ext(self.uint_ty, self.glsl, 38, &[packed, max_finite]);
        let packed = select(self, is_zero, zero, packed);
        let finite = u(self, 197, packed, sign);

        // NVIDIA __fmaf_rz: invalid 0*Inf or opposite infinities gives NaN;
        // exact cancellation gives +0, equal signed zeros retain their sign.
        // Payloads are unspecified; use the existing directed-FMUL quiet NaN.
        let product_inf = pred(self, 166, infinities[0], infinities[1]);
        let invalid_a = pred(self, 167, infinities[0], zeros[1]);
        let invalid_b = pred(self, 167, infinities[1], zeros[0]);
        let invalid_product = pred(self, 166, invalid_a, invalid_b);
        let opposite_sign = pred(self, 171, product_sign, signs[2]);
        let both_inf = pred(self, 167, product_inf, infinities[2]);
        let invalid_sum = pred(self, 167, both_inf, opposite_sign);
        let nan = pred(self, 166, nans[0], nans[1]);
        let nan = pred(self, 166, nan, nans[2]);
        let nan = pred(self, 166, nan, invalid_product);
        let nan = pred(self, 166, nan, invalid_sum);
        let product_inf_value = u(self, 197, product_sign, inf);
        let result = select(self, infinities[2], args[2], finite);
        let result = select(self, product_inf, product_inf_value, result);
        select(self, nan, abs_mask, result)
    }

    /// Defined also for zero, so every executed shift stays in 0..64.
    fn fma_rtz_top(&mut self, value: u32) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        let shift32 = self.uconst(32);
        let high = self.module.with_id(194, ty, &[value, shift32]);
        let high = self.module.with_id(113, self.uint_ty, &[high]);
        let low = self.module.with_id(113, self.uint_ty, &[value]);
        let has_high = self.module.with_id(171, self.bool_ty, &[high, self.zero]);
        let word = self
            .module
            .with_id(169, self.uint_ty, &[has_high, high, low]);
        let top = self
            .module
            .ext(self.uint_ty, self.glsl, GLSL_FIND_U_MSB, &[word]);
        let is_zero = self.module.with_id(170, self.bool_ty, &[word, self.zero]);
        let top = self
            .module
            .with_id(169, self.uint_ty, &[is_zero, self.zero, top]);
        let extra = self
            .module
            .with_id(169, self.uint_ty, &[has_high, shift32, self.zero]);
        self.module.with_id(128, self.uint_ty, &[top, extra])
    }

    /// Both inputs have their leading bit at 62: shifts >=63 all jam to 0/1.
    fn fma_rtz_shift_jam(&mut self, value: u32, distance: u32) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        let limit = self.uconst(63);
        let shift = self
            .module
            .ext(self.uint_ty, self.glsl, 38, &[distance, limit]);
        let quotient = self.module.with_id(194, ty, &[value, shift]);
        let restored = self.module.with_id(196, ty, &[quotient, shift]);
        let lost = self.module.with_id(171, self.bool_ty, &[value, restored]);
        let sticky = self
            .module
            .with_id(169, self.uint_ty, &[lost, self.one, self.zero]);
        let sticky = self.native_widen(sticky);
        self.module.with_id(197, ty, &[quotient, sticky])
    }
}
