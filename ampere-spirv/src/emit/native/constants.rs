//! Executed constant-bank accesses retain per-load alignment and extent guards.
use super::*;
use rspirv2::operand::IdRef;
mod bounds;
mod immutable;
mod load;
mod outlined;
mod qualified;
mod vector;
pub(super) use outlined::Load;
pub(super) use qualified::Domain;

pub(in crate::emit) struct VectorLoad {
    pub values: Vec<u32>,
    /// (slow scalar entry, common join); absent for a proved complete read.
    pub fallback: Option<(u32, u32)>,
}

impl Gen {
    pub(in crate::emit) fn native_cbuf(&mut self, bank: u32, byte: u32, site: u32) -> u32 {
        self.native_cbuf_typed(bank, byte, site, 4)
    }

    pub(super) fn native_cbuf_typed(&mut self, bank: u32, byte: u32, site: u32, bytes: u32) -> u32 {
        // Match literal IDs only: indexed/partial accesses keep their original
        // bank guards, faults and indirect firstInstance publication.
        if self.stage == Stage::Vertex
            && bytes == 4
            && self.uint_literal(bank) == Some(0)
            && self.uint_literal(byte) == Some(crate::analysis::constants::FIRST_INSTANCE_BYTE)
        {
            return self
                .module
                .load(self.uint_ty, self.inputs[&Slot::BaseInstance]);
        }
        // Only a literal aligned 32-bit read of the original compute header
        // can use the dispatch builtin. Keep vector and dynamic memory paths.
        if self.stage == Stage::Compute
            && bytes == 4
            && self.uint_literal(bank) == Some(0)
            && let Some(axis) = self
                .uint_literal(byte)
                .and_then(crate::analysis::constants::compute_group_axis)
            && let Some(&groups) = self.builtins.get(&24)
        {
            let values = self.module.load(self.vec3u, groups);
            return self.module.extract(self.uint_ty, values, axis);
        }
        if let Some(value) = self.native_qualified_cbuf(bank, byte, bytes) {
            return value;
        }
        if let Some(literal) = self.uint_literal(bank) {
            if literal >= CBUF_COUNT as u32 {
                if literal != 24 {
                    let address = self.native_pair(byte, bank);
                    self.native_fault(address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
                }
                return self.zero;
            }
            // Fixed addresses need one unsigned extent test, not the generic
            // helper's dynamic offset, overflow, and alignment protocol.
            if self.uint_literal(byte).is_none()
                && let Some(value) = self.native_outlined_cbuf(bank, byte, site, bytes)
            {
                return value;
            }
            return self.native_guarded_cbuf(bank, byte, site, bytes).0;
        }

        let count = self.uconst(CBUF_COUNT as u32);
        let valid_bank = spv_binary!(self.module, OpULessThan, self.bool_ty, bank, count);
        let valid_label = self.module.id();
        let bad_label = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid_bank, valid_label, bad_label);
        self.module.label_id(bad_label);
        let unbound_bank = self.uconst(24);
        let unbound = spv_binary!(self.module, OpIEqual, self.bool_ty, bank, unbound_bank);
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
        let (value, read_end) = self.native_guarded_cbuf(bank, byte, site, bytes);
        self.module.branch(done);
        self.module.label_id(done);
        spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(self.zero), IdRef::from(checked)), (IdRef::from(value), IdRef::from(read_end))].into_iter().collect())
    }

    /// Valid bank index; byte authority remains an executed condition.
    fn native_guarded_cbuf(&mut self, bank: u32, byte: u32, site: u32, bytes: u32) -> (u32, u32) {
        let (physical, size) = self.native_cbuf_descriptor(bank);
        let bounds = self.native_cbuf_bounds(size, byte, bytes);
        let load = self.module.id();
        let fault = self.module.id();
        let merged = self.module.id();
        self.module.selection_merge(merged);
        self.module.branch_cond(bounds.valid, load, fault);
        self.module.label_id(load);
        let offset = if let Some(byte) = self.uint_literal(byte) {
            self.native_u64(u64::from(byte))
        } else {
            self.native_widen(byte)
        };
        let at = self.native_add(physical, offset);
        let word = self.native_cbuf_scalar_read(bank, at, bytes);
        // A mixed-policy dynamic bank may have emitted its own read merge.
        let read_end = self.module.id();
        self.module.branch(read_end);
        self.module.label_id(read_end);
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
        let word = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(word), IdRef::from(read_end)), (IdRef::from(self.zero), IdRef::from(failed))].into_iter().collect());
        (word, merged)
    }

    fn native_cbuf_scalar_read(&mut self, bank: u32, address: u32, bytes: u32) -> u32 {
        let n = self.native.as_ref().unwrap();
        let (ty, pointer) = match bytes {
            1 => (n.uint8, n.ptr8),
            2 => (n.uint16, n.ptr16),
            _ => (self.uint_ty, n.ptr32),
        };
        let word = self.native_cbuf_read(bank, ty, pointer, address, bytes);
        if bytes < 4 {
            spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(word))
        } else {
            word
        }
    }
}
