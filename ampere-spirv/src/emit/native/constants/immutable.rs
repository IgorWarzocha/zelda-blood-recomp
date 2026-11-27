//! The selected executable retains the host's admitted private-bank policy.
//! Actual loads keep their original bounds, fault order and alias semantics.
use super::*;
use rspirv2::operand::IdRef;

impl Gen {
    pub(super) fn native_cbuf_readonly(&self, bank: u32) -> Option<bool> {
        let all = (1u32 << CBUF_COUNT) - 1;
        let mask = self.native.as_ref().unwrap().readonly_constant_banks & all;
        if mask == 0 || mask == all {
            return Some(mask != 0);
        }
        self.uint_literal(bank)
            .filter(|&bank| bank < CBUF_COUNT as u32)
            .map(|literal| mask & (1 << literal) != 0)
    }

    pub(super) fn native_cbuf_memory_read(
        &mut self,
        ty: u32,
        pointer: u32,
        address: u32,
        bytes: u32,
        readonly: bool,
    ) -> u32 {
        if readonly {
            self.native_readonly_data(ty, address, bytes)
        } else {
            let pointer = spv_result!(self.module, OpConvertUToPtr, pointer, integer_value: IdRef::from(address));
            self.native_global_load(ty, pointer, bytes, None)
        }
    }

    pub(super) fn native_cbuf_read(
        &mut self,
        bank: u32,
        ty: u32,
        pointer: u32,
        address: u32,
        bytes: u32,
    ) -> u32 {
        if let Some(readonly) = self.native_cbuf_readonly(bank) {
            return self.native_cbuf_memory_read(ty, pointer, address, bytes, readonly);
        }
        // The original executed bank guard dominates this dynamic selection.
        // Select from the executable's policy; never reload root-bank flags.
        let mask = self.uconst(self.native.as_ref().unwrap().readonly_constant_banks);
        let shifted = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, mask, bank);
        let one = self.uconst(1);
        let bits = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, shifted, one);
        let immutable = spv_binary!(self.module, OpINotEqual, self.bool_ty, bits, self.zero);
        let readonly = self.module.id();
        let mutable = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(immutable, readonly, mutable);
        self.module.label_id(readonly);
        let fixed = self.native_cbuf_memory_read(ty, pointer, address, bytes, true);
        self.module.branch(done);
        self.module.label_id(mutable);
        let current = self.native_cbuf_memory_read(ty, pointer, address, bytes, false);
        self.module.branch(done);
        self.module.label_id(done);
        spv_result!(self.module, OpPhi, ty, pair_id_ref_id_ref: [(IdRef::from(fixed), IdRef::from(readonly)), (IdRef::from(current), IdRef::from(mutable))].into_iter().collect())
    }
}
