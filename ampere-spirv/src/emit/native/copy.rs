//! LDGSTS uses real bounded global loads and workgroup stores. Synchronous
//! instruction completion is a deliberate native implementation of the guest
//! copy groups, not omitted copies or invented scoreboard completion.
use super::*;
use crate::instruction::Word;
use rspirv2::core::operands::StorageClass;
use rspirv2::operand::IdRef;

impl Gen {
    pub(super) fn native_global_to_shared(&mut self, word: Word) -> Result<(), Error> {
        let promoted = word.word(2) & !0x0780003f == 0x08101d40;
        let descriptor = word.word(2) & !0x0380007f == 0x0c101c00
            && word.bits(64, 6) < 63
            && word.bits(64, 1) == 0;
        let n = self.native.as_ref().unwrap();
        let (shared, shared_bytes, site) = (n.shared, n.shared_bytes, n.site);
        let global = word.bits(24, 8) as u8;
        if (!promoted && !descriptor)
            || word.word(1) & 0xf000 != 0
            || shared == 0
            || global >= 254
            || global % 2 != 0
        {
            return Err(self.native_mode(word));
        }
        let address = self.reg(word.bits(16, 8) as u8);
        let offset = (word.bits(48, 16) as i16 as i32) << 4;
        let offset = self.uconst(offset as u32);
        let address = spv_binary!(self.module, OpIAdd, self.uint_ty, address, offset);
        let low = self.reg(global);
        let high = self.reg(global + 1);
        let guest = self.native_pair(low, high);
        let offset = (word.bits(32, 12) as i32) << 20 >> 20;
        let offset = self.native_u64(offset as i64 as u64);
        let guest = self.native_add(guest, offset);
        let enable = self.guard(Guard {
            slot: word.bits(87, 3) as u8,
            negate: word.bits(if promoted { 90 } else { 70 }, 1) != 0,
            uniform: false,
        });
        let bounded = if shared_bytes >= 16 {
            let limit = self.uconst(shared_bytes - 16);
            spv_binary!(self.module, OpULessThanEqual, self.bool_ty, address, limit)
        } else {
            self.false_id
        };
        let mask = self.uconst(3);
        let alignment = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, address, mask);
        let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, self.zero);
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, bounded, aligned);
        let body = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        if self.native_fault_reporting() {
            let fault = self.module.id();
            self.module.branch_cond(valid, body, fault);
            self.module.label_id(fault);
            let failed = self.native_widen(address);
            self.native_fault(failed, 16, ACCESS_SHARED | ACCESS_WRITE, site);
            self.module.branch(done);
        } else {
            self.module.branch_cond(valid, body, done);
        }
        self.module.label_id(body);
        let read = self.module.id();
        let zero = self.module.id();
        let copied = self.module.id();
        self.module.selection_merge(copied);
        self.module.branch_cond(enable, read, zero);
        self.module.label_id(zero);
        for component in 0..4 {
            self.native_copy_store(address, component, self.zero);
        }
        self.module.branch(copied);
        self.module.label_id(read);
        // A 4B-aligned in-page 16B copy can never cross a 4 KiB page boundary,
        // so ONE page-table lookup with `bytes = 1` decides the vector copy
        // without duplicating the walk in `native_copy_scalar`.
        if self.native.as_ref().unwrap().fault_capture.is_none() {
            let physical = self.native_page_table_resolve(guest, 1, ACCESS_READ);
            let zero64 = self.native_u64(0);
            let resident = spv_binary!(self.module, OpINotEqual, self.bool_ty, physical, zero64);
            let addr_lo32 = spv_result!(
                self.module,
                OpUConvert,
                self.uint_ty,
                unsigned_value: IdRef::from(guest)
            );
            let mask3 = self.uconst(3);
            let low2 = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, addr_lo32, mask3);
            let word_aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, low2, self.zero);
            let mask4k = self.uconst(0xFFF);
            let off4k = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, addr_lo32, mask4k);
            let limit4k = self.uconst(0x1000 - 16);
            let single_page =
                spv_binary!(self.module, OpULessThanEqual, self.bool_ty, off4k, limit4k);
            let ok_addr = spv_binary!(
                self.module,
                OpLogicalAnd,
                self.bool_ty,
                word_aligned,
                single_page
            );
            let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, resident, ok_addr);
            let vector = self.module.id();
            let loaded = self.module.id();
            self.module.selection_merge(loaded);
            if self.native_fault_reporting() {
                let fault = self.module.id();
                self.module.branch_cond(valid, vector, fault);
                self.module.label_id(vector);
                let ty = self.module.type_vector(self.uint_ty, 4);
                let pointer = self
                    .module
                    .type_pointer(StorageClass::PhysicalStorageBuffer, ty);
                let pointer = spv_result!(self.module, OpConvertUToPtr, pointer, integer_value: IdRef::from(physical));
                let value = self.native_global_load(ty, pointer, 4, None);
                for component in 0..4 {
                    let word = self.module.extract(self.uint_ty, value, component);
                    self.native_copy_store(address, component, word);
                }
                self.module.branch(loaded);
                self.module.label_id(fault);
                self.native_fault(guest, 4, ACCESS_READ, site);
                self.module.branch(loaded);
            } else {
                self.module.branch_cond(valid, vector, loaded);
                self.module.label_id(vector);
                let ty = self.module.type_vector(self.uint_ty, 4);
                let pointer = self
                    .module
                    .type_pointer(StorageClass::PhysicalStorageBuffer, ty);
                let pointer = spv_result!(self.module, OpConvertUToPtr, pointer, integer_value: IdRef::from(physical));
                let value = self.native_global_load(ty, pointer, 4, None);
                for component in 0..4 {
                    let word = self.module.extract(self.uint_ty, value, component);
                    self.native_copy_store(address, component, word);
                }
                self.module.branch(loaded);
            }
            self.module.label_id(loaded);
            self.module.branch(copied);
            self.module.label_id(copied);
            self.module.branch(done);
            self.module.label_id(done);
            return Ok(());
        }
        // A complete admitted span gives LDGSTS one native vector read, just as
        // LDG. Scalar-word alignment is sufficient for the original four words.
        let physical = self.native_find_span(guest, 16, ACCESS_READ, site, false);
        let valid = self.native_copy_aligned(physical);
        let vector = self.module.id();
        let scalar = self.module.id();
        let loaded = self.module.id();
        self.module.selection_merge(loaded);
        self.module.branch_cond(valid, vector, scalar);
        self.module.label_id(vector);
        let ty = self.module.type_vector(self.uint_ty, 4);
        let pointer = self
            .module
            .type_pointer(StorageClass::PhysicalStorageBuffer, ty);
        let pointer = spv_result!(self.module, OpConvertUToPtr, pointer, integer_value: IdRef::from(physical));
        let value = self.native_global_load(ty, pointer, 4, None);
        for component in 0..4 {
            let word = self.module.extract(self.uint_ty, value, component);
            self.native_copy_store(address, component, word);
        }
        self.module.branch(loaded);
        self.module.label_id(scalar);
        self.native_copy_scalar(guest, address, site);
        self.module.branch(loaded);
        self.module.label_id(loaded);
        self.module.branch(copied);
        self.module.label_id(copied);
        self.module.branch(done);
        self.module.label_id(done);
        Ok(())
    }

    fn native_copy_aligned(&mut self, physical: u32) -> u32 {
        let zero = self.native_u64(0);
        let resident = spv_binary!(self.module, OpINotEqual, self.bool_ty, physical, zero);
        let mask = self.native_u64(3);
        let ty = self.native.as_ref().unwrap().uint64;
        let alignment = spv_binary!(self.module, OpBitwiseAnd, ty, physical, mask);
        let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, zero);
        spv_binary!(self.module, OpLogicalAnd, self.bool_ty, resident, aligned)
    }

    fn native_copy_store(&mut self, address: u32, component: u32, value: u32) {
        let offset = self.uconst(component);
        self.native_copy_store_index(address, offset, value);
    }

    fn native_copy_store_index(&mut self, address: u32, offset: u32, value: u32) {
        let n = self.native.as_ref().unwrap();
        let (shared, pointer) = (n.shared, n.shared_pointer);
        let shift = self.uconst(2);
        let index = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            address,
            shift
        );
        let index = spv_binary!(self.module, OpIAdd, self.uint_ty, index, offset);
        let pointer = self.module.access_chain(pointer, shared, &[index]);
        self.coherent_store(pointer, value, StorageClass::Workgroup);
    }

    fn native_copy_scalar(&mut self, guest: u32, address: u32, site: u32) {
        // Cross-span, permission and alignment misses retain each original
        // component's fault and zero-filled partial shared-memory result in
        // one compact DontUnroll loop instead of 4x unrolled walks + faults.
        let ty = self.native.as_ref().unwrap().uint64;
        let cursor = self.native.as_ref().unwrap().lo;
        self.module.store(cursor, self.zero);
        let four = self.uconst(4);
        let shift2 = self.native_u64(2);
        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let component = self.module.load(self.uint_ty, cursor);
        let more = spv_binary!(self.module, OpULessThan, self.bool_ty, component, four);
        let mut loop_control = rspirv2::core::operands::LoopControl::default();
        loop_control.set_dont_unroll(true);
        self.module.emit(rspirv2::core::inst::OpLoopMerge {
            merge_block: IdRef::from(done),
            continue_target: IdRef::from(next),
            loop_control,
        });
        self.module.branch_cond(more, body, done);
        self.module.label_id(body);
        let wide = self.native_widen(component);
        let offset = spv_shift!(self.module, OpShiftLeftLogical, ty, wide, shift2);
        let at = self.native_add(guest, offset);
        let physical = self.native_find_span(at, 4, ACCESS_READ, site, false);
        let valid = self.native_copy_aligned(physical);
        let read = self.module.id();
        let fault = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(valid, read, fault);
        self.module.label_id(fault);
        self.native_fault(at, 4, ACCESS_READ, site);
        let fault_done = self.module.current_block();
        self.module.branch(checked);
        self.module.label_id(read);
        let loaded = self.native_read32(physical);
        self.module.branch(checked);
        self.module.label_id(checked);
        let value = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(loaded), IdRef::from(read)),
                (IdRef::from(self.zero), IdRef::from(fault_done)),
            ]
            .into_iter()
            .collect()
        );
        self.native_copy_store_index(address, component, value);
        self.module.branch(next);
        self.module.label_id(next);
        let next_comp = spv_binary!(self.module, OpIAdd, self.uint_ty, component, self.one);
        self.module.store(cursor, next_comp);
        self.module.branch(head);
        self.module.label_id(done);
    }
}
