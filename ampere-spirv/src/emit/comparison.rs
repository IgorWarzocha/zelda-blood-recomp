//! Float comparison predicates and numeric FSET results are distinct values.
use super::*;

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
        let opcode = match combine {
            0 => 167, // LogicalAnd
            1 => 166, // LogicalOr
            2 => 164, // LogicalNotEqual (XOR)
            _ => return Err(Error::Control),
        };
        let condition = self
            .module
            .with_id(opcode, self.bool_ty, &[comparison, predicate]);
        // FSET.BF is numeric 1.0/0.0. An all-ones predicate mask is a NaN
        // when consumed by the guest's following FMUL/FFMA colour arithmetic.
        let one = self.uconst(0x3f80_0000);
        Ok(self
            .module
            .with_id(169, self.uint_ty, &[condition, one, self.zero]))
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
        if code == 7 || code == 8 {
            let a_nan = self.module.with_id(156, self.bool_ty, &[left]);
            let b_nan = self.module.with_id(156, self.bool_ty, &[right]);
            let any = self.module.with_id(166, self.bool_ty, &[a_nan, b_nan]);
            return if code == 8 {
                any
            } else {
                self.module.with_id(168, self.bool_ty, &[any])
            };
        }
        let opcode = match code & 7 {
            1 => 184,
            2 => 180,
            3 => 188,
            4 => 186,
            5 => 182,
            6 => 190,
            _ => unreachable!(),
        } + u32::from(code >= 8);
        self.module.with_id(opcode, self.bool_ty, &[left, right])
    }
}
