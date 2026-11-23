//! A current private-bank proof permits scalar memory lowering without changing
//! executed bounds, alignment, fault order or aliased guest-bank reads.
use super::*;

impl Gen {
    pub(super) fn native_cbuf_read(
        &mut self,
        ty: u32,
        pointer: u32,
        address: u32,
        bytes: u32,
        flags: u32,
    ) -> u32 {
        let mask = self.uconst(CBUF_IMMUTABLE);
        let bits = self.module.with_id(199, self.uint_ty, &[flags, mask]);
        let immutable = self.module.with_id(171, self.bool_ty, &[bits, self.zero]);
        let readonly = self.module.id();
        let mutable = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(immutable, readonly, mutable);
        self.module.label_id(readonly);
        let fixed = self.native_readonly_data(ty, address, bytes);
        self.module.branch(done);
        self.module.label_id(mutable);
        let pointer = self.module.with_id(120, pointer, &[address]);
        let current = self.native_global_load(ty, pointer, bytes, None);
        self.module.branch(done);
        self.module.label_id(done);
        self.module
            .with_id(245, ty, &[fixed, readonly, current, mutable])
    }
}
