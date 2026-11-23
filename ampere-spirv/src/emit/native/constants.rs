//! Executed constant-bank accesses retain per-load alignment and extent guards.
use super::*;
mod bounds;
mod immutable;
mod load;
mod outlined;
mod qualified;
mod vector;
pub(super) use outlined::Load;

impl Gen {
    pub(in crate::emit) fn native_cbuf(&mut self, bank: u32, byte: u32, site: u32) -> u32 {
        self.native_cbuf_typed(bank, byte, site, 4)
    }

    pub(super) fn native_cbuf_typed(&mut self, bank: u32, byte: u32, site: u32, bytes: u32) -> u32 {
        // Match literal IDs only: indexed/partial accesses keep their original
        // bank guards, faults and indirect firstInstance publication.
        if self.stage == Stage::Vertex
            && bytes == 4
            && self.uints.get(&0) == Some(&bank)
            && self
                .uints
                .get(&crate::analysis::constants::FIRST_INSTANCE_BYTE)
                == Some(&byte)
        {
            return self
                .module
                .load(self.uint_ty, self.inputs[&Slot::BaseInstance]);
        }
        if let Some(value) = self.native_qualified_cbuf(bank, byte, bytes) {
            return value;
        }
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
        let bounds = self.native_cbuf_bounds(physical, size, byte, bytes);
        let load = self.module.id();
        let fault = self.module.id();
        let merged = self.module.id();
        self.module.selection_merge(merged);
        self.module.branch_cond(bounds.valid, load, fault);
        self.module.label_id(load);
        let offset = self.native_widen(byte);
        let at = self.native_add(physical, offset);
        let n = self.native.as_ref().unwrap();
        let (ty, pointer) = match bytes {
            1 => (n.uint8, n.ptr8),
            2 => (n.uint16, n.ptr16),
            _ => (self.uint_ty, n.ptr32),
        };
        let flags = self.native_cbuf_flags(bank);
        let word = self.native_cbuf_read(ty, pointer, at, bytes, flags);
        let word = if bytes < 4 {
            self.module.with_id(113, self.uint_ty, &[word])
        } else {
            word
        };
        self.store(result, word);
        self.module.branch(merged);
        self.module.label_id(fault);
        let zero_bound = self.native_cbuf_zero_bound(bank, size, &bounds);
        let report = self.module.id();
        let failed = self.module.id();
        self.module.selection_merge(failed);
        self.module.branch_cond(zero_bound, failed, report);
        self.module.label_id(report);
        let address = self.native_pair(byte, bank);
        self.native_fault(address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
        self.module.branch(failed);
        self.module.label_id(failed);
        self.module.branch(merged);
        self.module.label_id(merged);
        self.module.branch(done);
        self.module.label_id(done);
        self.module.load(self.uint_ty, result)
    }
}
