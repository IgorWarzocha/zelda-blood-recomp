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
        let row_base = self.module.with_id(128, self.uint_ty, &[base, offset]);
        let lane = self.native_lane();
        let mask = self.uconst(3);
        let low_bits = self.module.with_id(199, self.uint_ty, &[row_base, mask]);
        let aligned = self
            .module
            .with_id(170, self.bool_ty, &[low_bits, self.zero]);
        let bounded = if size >= 16 {
            let limit = self.uconst(size - 16);
            self.module.with_id(178, self.bool_ty, &[row_base, limit])
        } else {
            self.false_id
        };
        let mut valid = self.module.with_id(167, self.bool_ty, &[aligned, bounded]);
        if count < 4 {
            // Only the first 8/16 lanes supply row bases for x1/x2. Ignoring
            // unused row inputs does not waive participation by those lanes.
            let rows = self.uconst(count * 8);
            let unused = self.module.with_id(174, self.bool_ty, &[lane, rows]);
            valid = self.module.with_id(166, self.bool_ty, &[valid, unused]);
        }
        // Requiring every bit also proves every shuffle peer is active. Each
        // 32-lane guest warp qualifies independently on a wave64 host.
        let votes = self.native_ballot(valid);
        let full = self.uconst(u32::MAX);
        let valid = self.module.with_id(170, self.bool_ty, &[votes, full]);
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
        let row = self.module.with_id(194, self.uint_ty, &[lane, two]);
        let parity = self.module.with_id(199, self.uint_ty, &[row, self.one]);
        let odd = self.module.with_id(171, self.bool_ty, &[parity, self.zero]);
        let mask = self.uconst(3);
        let column = self.module.with_id(199, self.uint_ty, &[lane, mask]);
        let first_row = self.module.with_id(196, self.uint_ty, &[column, self.one]);
        let selected_row = self.module.with_id(128, self.uint_ty, &[first_row, parity]);
        let mask = self.uconst(24);
        let column_pair = self.module.with_id(199, self.uint_ty, &[lane, mask]);
        let column_byte = self
            .module
            .with_id(194, self.uint_ty, &[column_pair, self.one]);
        let four = self.uconst(4);
        let peer = self.module.with_id(198, self.uint_ty, &[lane, four]);
        let shift = self.module.with_id(196, self.uint_ty, &[parity, four]);
        let half_mask = self.uconst(0xffff);
        let sixteen = self.uconst(16);
        for matrix in 0..count {
            let matrix_row = self.uconst(matrix * 8);
            let source_lane = self
                .module
                .with_id(128, self.uint_ty, &[selected_row, matrix_row]);
            let row_base = self.native_shuffle(base, source_lane);
            let address = self
                .module
                .with_id(128, self.uint_ty, &[row_base, column_byte]);
            let own = self.native_matrix_shared_word(address, 4);
            let other = self.native_shuffle(own, peer);
            let first = self.module.with_id(169, self.uint_ty, &[odd, other, own]);
            let second = self.module.with_id(169, self.uint_ty, &[odd, own, other]);
            let first = self.module.with_id(194, self.uint_ty, &[first, shift]);
            let first = self.module.with_id(199, self.uint_ty, &[first, half_mask]);
            let second = self.module.with_id(194, self.uint_ty, &[second, shift]);
            let second = self.module.with_id(196, self.uint_ty, &[second, sixteen]);
            let packed = self.module.with_id(197, self.uint_ty, &[first, second]);
            self.module
                .store(self.regs[(dest + matrix) as usize], packed);
        }
    }
}
