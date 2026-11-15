//! Executed constant-bank accesses retain per-load alignment and extent guards.
use super::*;
mod load;
mod outlined;
mod vector;
pub(super) use outlined::Load;

impl Gen {
    pub(in crate::emit) fn native_cbuf(&mut self, bank: u32, byte: u32, site: u32) -> u32 {
        self.native_cbuf_typed(bank, byte, site, 4)
    }

    pub(super) fn native_cbuf_typed(&mut self, bank: u32, byte: u32, site: u32, bytes: u32) -> u32 {
        if let Some(value) = self.native_outlined_cbuf(bank, byte, site, bytes) {
            return value;
        }
        let result = self.native.as_ref().unwrap().cb_result;
        self.store(result, self.zero);
        let count = self.uconst(CBUF_COUNT as u32);
        let valid_bank = self.module.with_id(176, self.bool_ty, &[bank, count]);
        let valid_label = self.module.id();
        let bad_label = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid_bank, valid_label, bad_label);
        self.module.label_id(bad_label);
        let unbound_bank = self.uconst(24);
        let unbound = self
            .module
            .with_id(170, self.bool_ty, &[bank, unbound_bank]);
        let failed = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(unbound, checked, failed);
        self.module.label_id(failed);
        let address = self.native_pair(byte, bank);
        self.native_fault(address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
        self.module.branch(checked);
        self.module.label_id(checked);
        self.module.branch(done);
        self.module.label_id(valid_label);
        let (physical, size) = self.native_cbuf_descriptor(bank);
        let width = self.uconst(bytes);
        let size_ok = self.module.with_id(174, self.bool_ty, &[size, width]);
        let limit = self.module.with_id(130, self.uint_ty, &[size, width]);
        let offset_ok = self.module.with_id(178, self.bool_ty, &[byte, limit]);
        let valid = self
            .module
            .with_id(167, self.bool_ty, &[size_ok, offset_ok]);
        let zero64 = self.native_u64(0);
        let address_ok = self.module.with_id(171, self.bool_ty, &[physical, zero64]);
        let valid = self.module.with_id(167, self.bool_ty, &[valid, address_ok]);
        let mask = self.uconst(bytes - 1);
        let alignment = self.module.with_id(199, self.uint_ty, &[byte, mask]);
        let aligned = self
            .module
            .with_id(170, self.bool_ty, &[alignment, self.zero]);
        let valid = self.module.with_id(167, self.bool_ty, &[valid, aligned]);
        let load = self.module.id();
        let fault = self.module.id();
        let merged = self.module.id();
        self.module.selection_merge(merged);
        self.module.branch_cond(valid, load, fault);
        self.module.label_id(load);
        let offset = self.native_widen(byte);
        let at = self.native_add(physical, offset);
        let n = self.native.as_ref().unwrap();
        let (ty, pointer) = match bytes {
            1 => (n.uint8, n.ptr8),
            2 => (n.uint16, n.ptr16),
            _ => (self.uint_ty, n.ptr32),
        };
        let pointer = self.module.with_id(120, pointer, &[at]);
        let word = self.module.load_aligned(ty, pointer, bytes);
        let word = if bytes < 4 {
            self.module.with_id(113, self.uint_ty, &[word])
        } else {
            word
        };
        self.store(result, word);
        self.module.branch(merged);
        self.module.label_id(fault);
        let address = self.native_pair(byte, bank);
        self.native_fault(address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
        self.module.branch(merged);
        self.module.label_id(merged);
        self.module.branch(done);
        self.module.label_id(done);
        self.module.load(self.uint_ty, result)
    }
}
