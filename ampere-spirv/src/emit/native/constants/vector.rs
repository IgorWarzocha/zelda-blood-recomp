//! Full vector admission falls back to per-word bounds and fault ordering.
use super::*;

impl Gen {
    pub(in crate::emit) fn native_cbuf_coordinates(
        &mut self,
        address: u32,
        bank: u32,
        flat: bool,
    ) -> (u32, u32) {
        if flat {
            let shift = self.uconst(16);
            let bank = self.module.with_id(194, self.uint_ty, &[address, shift]);
            let mask = self.uconst(65535);
            let byte = self.module.with_id(199, self.uint_ty, &[address, mask]);
            (bank, byte)
        } else {
            (self.uconst(bank), address)
        }
    }

    /// The caller publishes the fast vector, branches to done, then emits its
    /// original scalar path at slow. Failed vector qualification never faults.
    /// A user-uniform boundary preserves each valid word and zeros only the
    /// out-of-range words; driver/source banks keep scalar executed faults.
    pub(in crate::emit) fn native_cbuf_vector_begin(
        &mut self,
        bank: u32,
        byte: u32,
        words: u32,
        flat: bool,
    ) -> (u32, u32, Vec<u32>) {
        let (physical, size) = self.native_cbuf_vector_descriptor(bank);
        let width = self.uconst(words * 4);
        let size_ok = self.module.with_id(174, self.bool_ty, &[size, width]);
        let limit = self.module.with_id(130, self.uint_ty, &[size, width]);
        let offset_ok = self.module.with_id(178, self.bool_ty, &[byte, limit]);
        let valid = self
            .module
            .with_id(167, self.bool_ty, &[size_ok, offset_ok]);
        let zero64 = self.native_u64(0);
        let present = self.module.with_id(171, self.bool_ty, &[physical, zero64]);
        let valid = self.module.with_id(167, self.bool_ty, &[valid, present]);
        let mask = self.uconst(3);
        let low = self.module.with_id(199, self.uint_ty, &[byte, mask]);
        let aligned = self.module.with_id(170, self.bool_ty, &[low, self.zero]);
        let mut valid = self.module.with_id(167, self.bool_ty, &[valid, aligned]);
        if flat {
            // Flat addressing extracts the bank separately for every word.
            // A vector must not cross that 16-bit byte-field boundary.
            let end = self.uconst(65536 - words * 4);
            let same_bank = self.module.with_id(178, self.bool_ty, &[byte, end]);
            valid = self.module.with_id(167, self.bool_ty, &[valid, same_bank]);
        }
        let fast = self.module.id();
        let slow = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, fast, slow);
        self.module.label_id(fast);
        let offset = self.native_widen(byte);
        let at = self.native_add(physical, offset);
        let ty = self.module.type_vector(self.uint_ty, words);
        let pointer = self.module.type_pointer(5349, ty);
        let pointer = self.module.with_id(120, pointer, &[at]);
        // Bank word alignment does not imply natural vector alignment.
        let vector = self.native_global_load(ty, pointer, 4, None);
        let values = (0..words)
            .map(|component| self.module.with_id(81, self.uint_ty, &[vector, component]))
            .collect();
        (done, slow, values)
    }

    pub(in crate::emit::native) fn native_cbuf_pair(
        &mut self,
        bank: u32,
        byte: u32,
        site: u32,
    ) -> (u32, u32) {
        let (done, slow, fast) = self.native_cbuf_vector_begin(bank, byte, 2, false);
        let fast_end = self.module.id();
        self.module.branch(fast_end);
        self.module.label_id(fast_end);
        self.module.branch(done);
        self.module.label_id(slow);
        // Both operands are read before either destination is published, so
        // faults in this arm see the same architectural state as scalar IMAD.
        let low = self.native_cbuf(bank, byte, site);
        let four = self.uconst(4);
        let high_byte = self.module.with_id(128, self.uint_ty, &[byte, four]);
        let high = self.native_cbuf(bank, high_byte, site);
        let slow_end = self.module.id();
        self.module.branch(slow_end);
        self.module.label_id(slow_end);
        self.module.branch(done);
        self.module.label_id(done);
        let low = self
            .module
            .with_id(245, self.uint_ty, &[fast[0], fast_end, low, slow_end]);
        let high = self
            .module
            .with_id(245, self.uint_ty, &[fast[1], fast_end, high, slow_end]);
        (low, high)
    }

    fn native_cbuf_vector_descriptor(&mut self, bank: u32) -> (u32, u32) {
        if let Some((&literal, _)) = self.uints.iter().find(|(_, id)| **id == bank) {
            if literal < CBUF_COUNT as u32 {
                return self.native_cbuf_descriptor(bank);
            }
            return (self.native_u64(0), self.zero);
        }
        let count = self.uconst(CBUF_COUNT as u32);
        let valid = self.module.with_id(176, self.bool_ty, &[bank, count]);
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
        let physical = self
            .module
            .with_id(245, ty, &[zero, absent, physical, load]);
        let size = self
            .module
            .with_id(245, self.uint_ty, &[self.zero, absent, size, load]);
        (physical, size)
    }
}
