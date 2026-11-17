//! A valid user-uniform descriptor separates its readable extent from faults.
use super::*;

pub(super) struct Bounds {
    pub valid: u32,
    authority: u32,
}

impl Gen {
    pub(super) fn native_cbuf_bounds(
        &mut self,
        physical: u32,
        size: u32,
        byte: u32,
        bytes: u32,
    ) -> Bounds {
        let width = self.uconst(bytes);
        let size_ok = self.module.with_id(174, self.bool_ty, &[size, width]);
        let limit = self.module.with_id(130, self.uint_ty, &[size, width]);
        let offset_ok = self.module.with_id(178, self.bool_ty, &[byte, limit]);
        let extent = self
            .module
            .with_id(167, self.bool_ty, &[size_ok, offset_ok]);
        let zero64 = self.native_u64(0);
        let present = self.module.with_id(171, self.bool_ty, &[physical, zero64]);
        let mask = self.uconst(bytes - 1);
        let low = self.module.with_id(199, self.uint_ty, &[byte, mask]);
        let aligned = self.module.with_id(170, self.bool_ty, &[low, self.zero]);
        let authority = self.module.with_id(167, self.bool_ty, &[present, aligned]);
        let valid = self.module.with_id(167, self.bool_ty, &[extent, authority]);
        Bounds { valid, authority }
    }

    /// Called only after full read qualification failed. Compatibility zero is
    /// therefore an extent failure of a present, aligned user uniform; missing
    /// owners, empty descriptors and driver/source banks retain their fault.
    pub(super) fn native_cbuf_zero_bound(&mut self, bank: u32, size: u32, bounds: &Bounds) -> u32 {
        let end = self.native.as_ref().unwrap().user_cbuf_end;
        if end <= 3 {
            return self.false_id;
        }
        let first = self.uconst(3);
        let end = self.uconst(end);
        let lower = self.module.with_id(174, self.bool_ty, &[bank, first]);
        let upper = self.module.with_id(176, self.bool_ty, &[bank, end]);
        let user = self.module.with_id(167, self.bool_ty, &[lower, upper]);
        let nonempty = self.module.with_id(171, self.bool_ty, &[size, self.zero]);
        let user = self.module.with_id(167, self.bool_ty, &[user, nonempty]);
        self.module
            .with_id(167, self.bool_ty, &[user, bounds.authority])
    }
}
