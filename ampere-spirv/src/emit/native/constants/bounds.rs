//! A valid user-uniform descriptor separates its readable extent from faults.
use super::*;

pub(super) struct Bounds {
    pub valid: u32,
    aligned: u32,
}

impl Gen {
    pub(super) fn native_cbuf_bounds(&mut self, size: u32, byte: u32, bytes: u32) -> Bounds {
        if let Some(offset) = self.uint_literal(byte) {
            let aligned = if offset % bytes == 0 {
                self.true_id
            } else {
                self.false_id
            };
            let valid = match offset.checked_add(bytes) {
                Some(end) if aligned == self.true_id => {
                    let end = self.uconst(end);
                    spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, size, end)
                }
                _ => self.false_id,
            };
            return Bounds { valid, aligned };
        }
        let end = self.uint_offset(byte, bytes);
        let no_wrap = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, end, byte);
        let in_bounds = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, end, size);
        let extent = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, no_wrap, in_bounds);
        let mask = self.uconst(bytes - 1);
        let low = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, byte, mask);
        let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, low, self.zero);
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, extent, aligned);
        Bounds { valid, aligned }
    }

    /// Called only after full read qualification failed. Compatibility zero is
    /// therefore an extent failure of a present, aligned user uniform; missing
    /// owners, empty descriptors and driver/source banks retain their fault.
    pub(super) fn native_cbuf_zero_bound(&mut self, bank: u32, size: u32, bounds: &Bounds) -> u32 {
        let end = self.native.as_ref().unwrap().user_cbuf_end;
        if end <= 3 || bounds.aligned == self.false_id {
            return self.false_id;
        }
        if let Some(bank) = self.uint_literal(bank) {
            if !(3..end).contains(&bank) {
                return self.false_id;
            }
            let present = spv_binary!(self.module, OpINotEqual, self.bool_ty, size, self.zero);
            return if bounds.aligned == self.true_id {
                present
            } else {
                spv_binary!(
                    self.module,
                    OpLogicalAnd,
                    self.bool_ty,
                    present,
                    bounds.aligned
                )
            };
        }
        let first = self.uconst(3);
        let end = self.uconst(end);
        let lower = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, bank, first);
        let upper = spv_binary!(self.module, OpULessThan, self.bool_ty, bank, end);
        let user = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, lower, upper);
        let nonempty = spv_binary!(self.module, OpINotEqual, self.bool_ty, size, self.zero);
        let user = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, user, nonempty);
        spv_binary!(
            self.module,
            OpLogicalAnd,
            self.bool_ty,
            user,
            bounds.aligned
        )
    }
}
