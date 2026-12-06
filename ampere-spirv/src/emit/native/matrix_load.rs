//! Guest matrix-fragment loads with exact shared-memory admission.
use super::*;
use crate::instruction::Word;
use rspirv2::core::operands::StorageClass;
mod outlined;
mod transpose;
pub(super) use outlined::Load;

#[derive(Clone, Copy)]
enum ReadGuard {
    Proven,
    Inline,
}

impl Gen {
    pub(super) fn native_matrix_load(&mut self, word: Word) -> Result<(), Error> {
        let count_bits = word.bits(72, 2);
        if count_bits == 3 || word.predicate() != 7 || word.word(2) & !0x0800_4300 != 0 {
            return Err(self.native_mode(word));
        }
        let count = 1 << count_bits;
        let destination = word.bits(16, 8);
        if destination % count != 0 || destination + count > 255 {
            return Err(self.native_mode(word));
        }
        let mut base = self.reg(word.bits(24, 8) as u8);
        if word.bits(91, 1) != 0 {
            let uniform = self.native_uniform(word.bits(32, 6));
            base = spv_binary!(self.module, OpIAdd, self.uint_ty, base, uniform);
        } else if word.bits(32, 8) != 0 {
            return Err(self.native_mode(word));
        }
        let offset = self.uconst(word.bits(40, 24));
        if word.bits(78, 1) != 0 {
            return self.native_matrix_transposed_load(base, offset, destination, count);
        }
        self.native_matrix_load_scalar(base, offset, destination, count, false)
    }

    fn native_matrix_load_scalar(
        &mut self,
        base: u32,
        offset: u32,
        destination: u32,
        count: u32,
        transposed: bool,
    ) -> Result<(), Error> {
        let lane = self.native_lane();
        let three = self.uconst(3);
        let two = self.uconst(2);
        let row = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, lane, two);
        let column = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lane, three);
        let mut addresses = Vec::new();
        for matrix in 0..count {
            if transposed {
                let first_row = spv_shift!(
                    self.module,
                    OpShiftLeftLogical,
                    self.uint_ty,
                    column,
                    self.one
                );
                let column_byte =
                    spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, row, self.one);
                for half in 0..2 {
                    let bump = self.uconst(matrix * 8 + half);
                    let source_lane =
                        spv_binary!(self.module, OpIAdd, self.uint_ty, first_row, bump);
                    let address = self.native_shuffle(base, source_lane);
                    let address =
                        spv_binary!(self.module, OpIAdd, self.uint_ty, address, column_byte);
                    let address = spv_binary!(self.module, OpIAdd, self.uint_ty, address, offset);
                    addresses.push(address);
                }
            } else {
                let bump = self.uconst(matrix * 8);
                let source_lane = spv_binary!(self.module, OpIAdd, self.uint_ty, row, bump);
                let address = self.native_shuffle(base, source_lane);
                let column_byte =
                    spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, column, two);
                let address = spv_binary!(self.module, OpIAdd, self.uint_ty, address, column_byte);
                let address = spv_binary!(self.module, OpIAdd, self.uint_ty, address, offset);
                addresses.push(address);
            }
        }
        let n = self.native.as_ref().unwrap();
        if n.shared == 0 {
            return Err(Error::Code);
        }
        if addresses.len() == 1 {
            return self.native_matrix_load_results(
                &addresses,
                destination,
                transposed,
                ReadGuard::Inline,
            );
        }
        // Max proves every complete extent without assuming any row layout.
        // OR retains every low address bit, so its alignment proves them all.
        let bytes = if transposed { 2 } else { 4 };
        let size = n.shared_bytes;
        let mut ranges: Vec<_> = addresses
            .iter()
            .map(|&address| (address, address))
            .collect();
        while ranges.len() > 1 {
            ranges = ranges
                .chunks(2)
                .map(|pair| {
                    let [(a_max, a_bits), (b_max, b_bits)] = pair else {
                        return pair[0];
                    };
                    (
                        self.module
                            .ext(self.uint_ty, self.glsl, 41, &[*a_max, *b_max]),
                        spv_binary!(self.module, OpBitwiseOr, self.uint_ty, *a_bits, *b_bits),
                    )
                })
                .collect();
        }
        let (maximum, bits) = ranges[0];
        let mask = self.uconst(bytes - 1);
        let alignment = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, mask);
        let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, self.zero);
        let bounded = if size >= bytes {
            let limit = self.uconst(size - bytes);
            spv_binary!(self.module, OpULessThanEqual, self.bool_ty, maximum, limit)
        } else {
            self.false_id
        };
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, aligned, bounded);
        let fast = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        if self.native_fault_reporting() {
            let slow = self.module.id();
            self.module.branch_cond(valid, fast, slow);
            self.module.label_id(fast);
            self.native_matrix_load_results(
                &addresses,
                destination,
                transposed,
                ReadGuard::Proven,
            )?;
            self.module.branch(done);
            self.module.label_id(slow);
            if self.native.as_ref().unwrap().fault_capture.is_some() {
                self.native_matrix_load_results(
                    &addresses,
                    destination,
                    transposed,
                    ReadGuard::Inline,
                )?;
            } else {
                // Diagnostic fault-reporting path: pick the exact first failing
                // address branchlessly and latch ONE fault.
                let mut failed_addr = *addresses.last().unwrap();
                let limit = (size >= bytes).then(|| self.uconst(size - bytes));
                for &addr in addresses.iter().rev().skip(1) {
                    let addr_align =
                        spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, addr, mask);
                    let addr_aligned =
                        spv_binary!(self.module, OpIEqual, self.bool_ty, addr_align, self.zero);
                    let addr_bounded = match limit {
                        Some(limit) => {
                            spv_binary!(self.module, OpULessThanEqual, self.bool_ty, addr, limit)
                        }
                        None => self.false_id,
                    };
                    let addr_ok = spv_binary!(
                        self.module,
                        OpLogicalAnd,
                        self.bool_ty,
                        addr_aligned,
                        addr_bounded
                    );
                    failed_addr = self.module.select(self.uint_ty, addr_ok, failed_addr, addr);
                }
                let guest = self.native_widen(failed_addr);
                let site = self.native.as_ref().unwrap().site;
                self.native_fault(guest, bytes, ACCESS_READ | ACCESS_SHARED, site);
            }
            self.module.branch(done);
        } else {
            self.module.branch_cond(valid, fast, done);
            self.module.label_id(fast);
            self.native_matrix_load_results(
                &addresses,
                destination,
                transposed,
                ReadGuard::Proven,
            )?;
            self.module.branch(done);
        }
        self.module.label_id(done);
        Ok(())
    }

    fn native_matrix_load_results(
        &mut self,
        addresses: &[u32],
        destination: u32,
        transposed: bool,
        guard: ReadGuard,
    ) -> Result<(), Error> {
        let width = if transposed { 2 } else { 4 };
        for (matrix, parts) in addresses.chunks(if transposed { 2 } else { 1 }).enumerate() {
            let mut words = Vec::new();
            for &address in parts {
                words.push(match guard {
                    ReadGuard::Proven => self.native_matrix_shared_word(address, width),
                    ReadGuard::Inline => self.native_matrix_shared_read(address, width)?,
                });
            }
            let value = if transposed {
                let shift = self.uconst(16);
                let high = spv_shift!(
                    self.module,
                    OpShiftLeftLogical,
                    self.uint_ty,
                    words[1],
                    shift
                );
                spv_binary!(self.module, OpBitwiseOr, self.uint_ty, words[0], high)
            } else {
                words[0]
            };
            // Keep the original per-matrix write order in the checked arm:
            // a later fault capture must see earlier completed destinations.
            self.module
                .store(self.regs[destination as usize + matrix], value);
        }
        Ok(())
    }

    fn native_matrix_shared_read(&mut self, address: u32, bytes: u32) -> Result<u32, Error> {
        let n = self.native.as_ref().unwrap();
        let (size, result, site) = (n.shared_bytes, n.cb_result, n.site);
        let mask = self.uconst(bytes - 1);
        let alignment = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, address, mask);
        let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, self.zero);
        let bounded = if size >= bytes {
            let limit = self.uconst(size - bytes);
            spv_binary!(self.module, OpULessThanEqual, self.bool_ty, address, limit)
        } else {
            self.false_id
        };
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, aligned, bounded);
        let body = self.module.id();
        let fault = self.module.id();
        let done = self.module.id();
        self.module.store(result, self.zero);
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, fault);
        self.module.label_id(fault);
        let guest = self.native_widen(address);
        self.native_fault(guest, bytes, ACCESS_READ | ACCESS_SHARED, site);
        self.module.branch(done);
        self.module.label_id(body);
        let value = self.native_matrix_shared_word(address, bytes);
        self.module.store(result, value);
        self.module.branch(done);
        self.module.label_id(done);
        Ok(self.module.load(self.uint_ty, result))
    }

    fn native_matrix_shared_word(&mut self, address: u32, bytes: u32) -> u32 {
        let n = self.native.as_ref().unwrap();
        let (space, pointer) = (n.shared, n.shared_pointer);
        let two = self.uconst(2);
        let index = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, address, two);
        let pointer = self.module.access_chain(pointer, space, &[index]);
        let value = self.coherent_load(self.uint_ty, pointer, StorageClass::Workgroup);
        if bytes == 2 {
            let mask = self.uconst(2);
            let lane = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, address, mask);
            let three = self.uconst(3);
            let shift = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, lane, three);
            let value = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, value, shift);
            let mask = self.uconst(0xffff);
            spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, value, mask)
        } else {
            value
        }
    }
}
