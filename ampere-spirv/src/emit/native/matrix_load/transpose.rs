//! Transpose packed shared words between pairs of guest-warp invocations.
use super::*;

impl Gen {
    pub(super) fn native_matrix_transposed_load(
        &mut self,
        base: u32,
        offset: u32,
        destination: u32,
        count: u32,
    ) -> Result<(), Error> {
        let native = self.native.as_ref().unwrap();
        if native.shared == 0 {
            return Err(Error::Code);
        }
        let size = native.shared_bytes;
        let row_base = spv_binary!(self.module, OpIAdd, self.uint_ty, base, offset);
        let lane = self.native_lane();
        let mask = self.uconst(3);
        let low_bits = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, row_base, mask);
        let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, low_bits, self.zero);
        let bounded = if size >= 16 {
            let limit = self.uconst(size - 16);
            spv_binary!(self.module, OpULessThanEqual, self.bool_ty, row_base, limit)
        } else {
            self.false_id
        };
        let mut valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, aligned, bounded);
        if count < 4 {
            // Only the first 8/16 lanes supply row bases for x1/x2. Ignoring
            // unused row inputs does not waive participation by those lanes.
            let rows = self.uconst(count * 8);
            let unused = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, lane, rows);
            valid = spv_binary!(self.module, OpLogicalOr, self.bool_ty, valid, unused);
        }
        // Requiring every bit also proves every shuffle peer is active. Each
        // 32-lane guest warp qualifies independently on a wave64 host.
        let votes = self.native_ballot(valid);
        let full = self.uconst(u32::MAX);
        let valid = spv_binary!(self.module, OpIEqual, self.bool_ty, votes, full);
        let fast = self.module.id();
        let slow = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, fast, slow);
        self.module.label_id(fast);
        self.native_matrix_transpose_words(row_base, lane, destination, count);
        self.module.branch(done);
        self.module.label_id(slow);
        self.native_matrix_load_scalar(base, offset, destination, count, true)?;
        self.module.branch(done);
        self.module.label_id(done);
        Ok(())
    }

    fn native_matrix_transpose_words(&mut self, base: u32, lane: u32, dest: u32, count: u32) {
        let two = self.uconst(2);
        let row = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, lane, two);
        let parity = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, row, self.one);
        let odd = spv_binary!(self.module, OpINotEqual, self.bool_ty, parity, self.zero);
        let mask = self.uconst(3);
        let column = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lane, mask);
        let first_row = spv_shift!(
            self.module,
            OpShiftLeftLogical,
            self.uint_ty,
            column,
            self.one
        );
        let selected_row = spv_binary!(self.module, OpIAdd, self.uint_ty, first_row, parity);
        let mask = self.uconst(24);
        let column_pair = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lane, mask);
        let column_byte = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            column_pair,
            self.one
        );
        let four = self.uconst(4);
        let peer = spv_binary!(self.module, OpBitwiseXor, self.uint_ty, lane, four);
        let shift = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, parity, four);
        let half_mask = self.uconst(0xffff);
        let sixteen = self.uconst(16);
        for matrix in 0..count {
            let matrix_row = self.uconst(matrix * 8);
            let source_lane =
                spv_binary!(self.module, OpIAdd, self.uint_ty, selected_row, matrix_row);
            let row_base = self.native_shuffle(base, source_lane);
            let address = spv_binary!(self.module, OpIAdd, self.uint_ty, row_base, column_byte);
            let own = self.native_matrix_shared_word(address, 4);
            let other = self.native_shuffle(own, peer);
            let first = self.module.select(self.uint_ty, odd, other, own);
            let second = self.module.select(self.uint_ty, odd, own, other);
            let first = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, first, shift);
            let first = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, first, half_mask);
            let second = spv_shift!(
                self.module,
                OpShiftRightLogical,
                self.uint_ty,
                second,
                shift
            );
            let second = spv_shift!(
                self.module,
                OpShiftLeftLogical,
                self.uint_ty,
                second,
                sixteen
            );
            let packed = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, first, second);
            self.module
                .store(self.regs[(dest + matrix) as usize], packed);
        }
    }
}
