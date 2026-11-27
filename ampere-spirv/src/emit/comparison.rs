//! Float comparison predicates and numeric FSET results are distinct values.
use super::*;
use rspirv2::operand::IdRef;

impl Gen {
    pub(super) fn float_set(
        &mut self,
        cmp: u8,
        a: Operand,
        b: Operand,
        combine: u8,
        input: Guard,
        flush: bool,
    ) -> Result<u32, Error> {
        let mut left = self.operand(a, true)?;
        let mut right = self.operand(b, true)?;
        if flush {
            left = self.native_flush_float(left);
            right = self.native_flush_float(right);
        }
        let comparison = self.float_comparison(cmp, left, right);
        let predicate = self.guard(input);
        let condition = match combine {
            0..=2 => self.combine_float_predicate(u32::from(combine), comparison, predicate),
            _ => return Err(Error::Control),
        };
        // FSET.BF is numeric 1.0/0.0. An all-ones predicate mask is a NaN
        // when consumed by the guest's following FMUL/FFMA colour arithmetic.
        let one = self.uconst(0x3f80_0000);
        Ok(self.module.select(self.uint_ty, condition, one, self.zero))
    }

    pub(super) fn float_comparison(&mut self, code: u8, left: u32, right: u32) -> u32 {
        if code == 0 {
            return self.false_id;
        }
        if code == 15 {
            return self.true_id;
        }
        let left = self.bitcast(self.float_ty, left);
        let right = self.bitcast(self.float_ty, right);
        self.float_comparison_values(u32::from(code), left, right)
    }

    pub(super) fn combine_float_predicate(&mut self, combine: u32, left: u32, right: u32) -> u32 {
        match combine {
            0 => spv_binary!(self.module, OpLogicalAnd, self.bool_ty, left, right),
            1 => spv_binary!(self.module, OpLogicalOr, self.bool_ty, left, right),
            _ => spv_binary!(self.module, OpLogicalEqual, self.bool_ty, left, right),
        }
    }

    pub(super) fn float_comparison_values(&mut self, code: u32, left: u32, right: u32) -> u32 {
        if code == 0 {
            return self.false_id;
        }
        if code == 15 {
            return self.true_id;
        }
        if code == 7 || code == 8 {
            let a_nan = spv_result!(self.module, OpIsNan, self.bool_ty, x: IdRef::from(left));
            let b_nan = spv_result!(self.module, OpIsNan, self.bool_ty, x: IdRef::from(right));
            let any = spv_binary!(self.module, OpLogicalOr, self.bool_ty, a_nan, b_nan);
            return if code == 8 {
                any
            } else {
                spv_unary!(self.module, OpLogicalNot, self.bool_ty, any)
            };
        }
        match code {
            1 => spv_binary!(self.module, OpFOrdLessThan, self.bool_ty, left, right),
            2 => spv_binary!(self.module, OpFOrdEqual, self.bool_ty, left, right),
            3 => spv_binary!(self.module, OpFOrdLessThanEqual, self.bool_ty, left, right),
            4 => spv_binary!(self.module, OpFOrdGreaterThan, self.bool_ty, left, right),
            5 => spv_binary!(self.module, OpFOrdNotEqual, self.bool_ty, left, right),
            6 => spv_binary!(
                self.module,
                OpFOrdGreaterThanEqual,
                self.bool_ty,
                left,
                right
            ),
            9 => spv_binary!(self.module, OpFUnordLessThan, self.bool_ty, left, right),
            10 => spv_binary!(self.module, OpFUnordEqual, self.bool_ty, left, right),
            11 => spv_binary!(
                self.module,
                OpFUnordLessThanEqual,
                self.bool_ty,
                left,
                right
            ),
            12 => spv_binary!(self.module, OpFUnordGreaterThan, self.bool_ty, left, right),
            13 => spv_binary!(self.module, OpFUnordNotEqual, self.bool_ty, left, right),
            14 => spv_binary!(
                self.module,
                OpFUnordGreaterThanEqual,
                self.bool_ty,
                left,
                right
            ),
            _ => unreachable!(),
        }
    }
}
