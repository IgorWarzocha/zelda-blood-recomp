//! Full vector admission falls back to per-word bounds and fault ordering.
use super::*;
use rspirv2::core::operands::StorageClass;
use rspirv2::operand::IdRef;

impl Gen {
    pub(in crate::emit) fn native_cbuf_coordinates(
        &mut self,
        address: u32,
        bank: u32,
        flat: bool,
    ) -> (u32, u32) {
        if flat {
            if let Some(address) = self.uint_literal(address) {
                return (self.uconst(address >> 16), self.uconst(address & 65535));
            }
            let shift = self.uconst(16);
            let bank = spv_shift!(
                self.module,
                OpShiftRightLogical,
                self.uint_ty,
                address,
                shift
            );
            let mask = self.uconst(65535);
            let byte = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, address, mask);
            (bank, byte)
        } else {
            (self.uconst(bank), address)
        }
    }

    /// The caller publishes the fast vector, then emits the original scalar
    /// path only if a dynamic fallback is needed. Qualification never faults.
    /// A user-uniform boundary preserves each valid word and zeros only the
    /// out-of-range words; driver/source banks keep scalar executed faults.
    pub(in crate::emit) fn native_cbuf_vector_begin(
        &mut self,
        bank: u32,
        byte: u32,
        words: u32,
        flat: bool,
    ) -> VectorLoad {
        if let Some(offset) = self.native_cbuf_proved_offset(bank, byte, words * 4, 4)
            && (!flat || offset <= 65536 - words * 4)
        {
            let address = self.native_cbuf_address(bank, offset);
            return VectorLoad {
                values: self.native_cbuf_vector_read(bank, address, words),
                fallback: None,
            };
        }
        let (physical, size) = self.native_cbuf_vector_descriptor(bank);
        let width = self.uconst(words * 4);
        let size_ok = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, size, width);
        let limit = spv_binary!(self.module, OpISub, self.uint_ty, size, width);
        let offset_ok = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, byte, limit);
        let mut valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, size_ok, offset_ok);
        if let Some(offset) = self.uint_literal(byte) {
            if offset % 4 != 0 {
                valid = self.false_id;
            }
        } else {
            let mask = self.uconst(3);
            let low = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, byte, mask);
            let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, low, self.zero);
            valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, valid, aligned);
        }
        if flat {
            // Flat addressing extracts the bank separately for every word.
            // A vector must not cross that 16-bit byte-field boundary.
            let end = self.uconst(65536 - words * 4);
            let same_bank = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, byte, end);
            valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, valid, same_bank);
        }
        let fast = self.module.id();
        let slow = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, fast, slow);
        self.module.label_id(fast);
        let offset = self.native_widen(byte);
        let at = self.native_add(physical, offset);
        VectorLoad {
            values: self.native_cbuf_vector_read(bank, at, words),
            fallback: Some((slow, done)),
        }
    }

    fn native_cbuf_vector_read(&mut self, bank: u32, at: u32, words: u32) -> Vec<u32> {
        let ty = self.module.type_vector(self.uint_ty, words);
        let pointer = self
            .module
            .type_pointer(StorageClass::PhysicalStorageBuffer, ty);
        // Bank word alignment does not imply natural vector alignment.
        // A mixed dynamic bank can borrow neither immutable ownership nor a
        // second guarded vector arm. Its original alias-visible form suffices.
        let readonly = self.native_cbuf_readonly(bank) == Some(true);
        let vector = self.native_cbuf_memory_read(ty, pointer, at, 4, readonly);
        (0..words)
            .map(|component| self.module.extract(self.uint_ty, vector, component))
            .collect()
    }

    pub(in crate::emit::native) fn native_cbuf_pair(
        &mut self,
        bank: u32,
        byte: u32,
        site: u32,
    ) -> (u32, u32) {
        let VectorLoad {
            values: fast,
            fallback,
        } = self.native_cbuf_vector_begin(bank, byte, 2, false);
        let Some((slow, done)) = fallback else {
            return (fast[0], fast[1]);
        };
        let fast_end = self.module.id();
        self.module.branch(fast_end);
        self.module.label_id(fast_end);
        self.module.branch(done);
        self.module.label_id(slow);
        // Both operands are read before either destination is published, so
        // faults in this arm see the same architectural state as scalar IMAD.
        let low = self.native_cbuf(bank, byte, site);
        let high_byte = self.uint_offset(byte, 4);
        let high = self.native_cbuf(bank, high_byte, site);
        let slow_end = self.module.id();
        self.module.branch(slow_end);
        self.module.label_id(slow_end);
        self.module.branch(done);
        self.module.label_id(done);
        let low = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(fast[0]), IdRef::from(fast_end)), (IdRef::from(low), IdRef::from(slow_end))].into_iter().collect());
        let high = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(fast[1]), IdRef::from(fast_end)), (IdRef::from(high), IdRef::from(slow_end))].into_iter().collect());
        (low, high)
    }

    fn native_cbuf_vector_descriptor(&mut self, bank: u32) -> (u32, u32) {
        if let Some(literal) = self.uint_literal(bank) {
            if literal < CBUF_COUNT as u32 {
                return self.native_cbuf_descriptor(bank);
            }
            return (self.native_u64(0), self.zero);
        }
        let count = self.uconst(CBUF_COUNT as u32);
        let valid = spv_binary!(self.module, OpULessThan, self.bool_ty, bank, count);
        let absent = self.module.id();
        let load = self.module.id();
        let done = self.module.id();
        self.module.branch(absent);
        self.module.label_id(absent);
        self.module.selection_merge(done);
        self.module.branch_cond(valid, load, done);
        self.module.label_id(load);
        let (physical, size) = self.native_cbuf_descriptor(bank);
        self.module.branch(done);
        self.module.label_id(done);
        let zero = self.native_u64(0);
        let ty = self.native.as_ref().unwrap().uint64;
        let physical = spv_result!(self.module, OpPhi, ty, pair_id_ref_id_ref: [(IdRef::from(zero), IdRef::from(absent)), (IdRef::from(physical), IdRef::from(load))].into_iter().collect());
        let size = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(self.zero), IdRef::from(absent)), (IdRef::from(size), IdRef::from(load))].into_iter().collect());
        (physical, size)
    }
}
