//! Executed constant-bank accesses retain per-load alignment and extent guards.
use super::*;
use rspirv2::operand::IdRef;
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
        // A mixed-policy dynamic bank emits its own inner selection merge.
        let read_end = if self.native_cbuf_readonly(bank).is_none() {
            let id = self.module.id();
            self.module.branch(id);
            self.module.label_id(id);
            id
        } else {
            load
        };
        self.module.branch(merged);
        self.module.label_id(fault);
        let hoisted_missing = self
            .native
            .as_ref()
            .filter(|n| n.fault_capture.is_none())
            .filter(|_| bounds.aligned == self.true_id)
            .and_then(|n| {
                let literal = self.uint_literal(bank)?;
                (n.user_cbuf_end > 3 && (3..n.user_cbuf_end).contains(&literal))
                    .then(|| n.cbuf_missing[literal as usize])
                    .flatten()
            });
        let failed = if let Some(report) = hoisted_missing {
            // Production aligned user-bank fast path: `size == 0` was hoisted
            // once at entry into a draw-uniform SSA bool.
            let address = self.native_pair(byte, bank);
            self.native_fault_cond(report, address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
            fault
        } else {
            let zero_bound = self.native_cbuf_zero_bound(bank, size, &bounds);
            if zero_bound == self.false_id {
                let address = self.native_pair(byte, bank);
                self.native_fault(address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
                if self.native.as_ref().unwrap().fault_capture.is_some() {
                    let id = self.module.id();
                    self.module.branch(id);
                    self.module.label_id(id);
                    id
                } else {
                    fault
                }
            } else if self.native.as_ref().unwrap().fault_capture.is_none() {
                // Production path: branchless conditional latch eliminates the
                // nested fault diamond while preserving OOB-returns-zero semantics.
                let report = spv_unary!(self.module, OpLogicalNot, self.bool_ty, zero_bound);
                let address = self.native_pair(byte, bank);
                self.native_fault_cond(report, address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
                fault
            } else {
                let report = self.module.id();
                let failed = self.module.id();
                self.module.selection_merge(failed);
                self.module.branch_cond(zero_bound, failed, report);
                self.module.label_id(report);
                let address = self.native_pair(byte, bank);
                self.native_fault(address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
                self.module.branch(failed);
                self.module.label_id(failed);
                failed
            }
        };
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

// A valid user-uniform descriptor separates its readable extent from faults.
struct Bounds {
    pub valid: u32,
    aligned: u32,
}

impl Gen {
    fn native_cbuf_bounds(&mut self, size: u32, byte: u32, bytes: u32) -> Bounds {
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
        if bytes == 1 {
            // Single-byte loads are always aligned and cannot wrap when byte < size.
            let valid = spv_binary!(self.module, OpULessThan, self.bool_ty, byte, size);
            return Bounds {
                valid,
                aligned: self.true_id,
            };
        }
        // Compute (size >= bytes) and (size - bytes) from the draw-uniform size
        // so loops over dynamic offsets hoist both and compare byte <= limit.
        let width = self.uconst(bytes);
        let size_ok = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, size, width);
        let limit = spv_binary!(self.module, OpISub, self.uint_ty, size, width);
        let offset_ok = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, byte, limit);
        let extent = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, size_ok, offset_ok);
        let mask = self.uconst(bytes - 1);
        let low = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, byte, mask);
        let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, low, self.zero);
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, extent, aligned);
        Bounds { valid, aligned }
    }

    /// Called only after full read qualification failed. Compatibility zero is
    /// therefore an extent failure of a present, aligned user uniform; missing
    /// owners, empty descriptors and driver/source banks retain their fault.
    fn native_cbuf_zero_bound(&mut self, bank: u32, size: u32, bounds: &Bounds) -> u32 {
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

// The selected executable retains the host's admitted private-bank policy.
// Actual loads keep their original bounds, fault order and alias semantics.
impl Gen {
    fn native_cbuf_readonly(&self, bank: u32) -> Option<bool> {
        let all = (1u32 << CBUF_COUNT) - 1;
        let mask = self.native.as_ref().unwrap().readonly_constant_banks & all;
        if mask == 0 || mask == all {
            return Some(mask != 0);
        }
        self.uint_literal(bank)
            .filter(|&bank| bank < CBUF_COUNT as u32)
            .map(|literal| mask & (1 << literal) != 0)
    }

    fn native_cbuf_memory_read(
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

    fn native_cbuf_read(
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
