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
        let fault = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, fault);
        self.module.label_id(fault);
        let failed = self.native_widen(address);
        self.native_fault(failed, 16, ACCESS_SHARED | ACCESS_WRITE, site);
        self.module.branch(done);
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
        let offset = self.uconst(component);
        let index = spv_binary!(self.module, OpIAdd, self.uint_ty, index, offset);
        let pointer = self.module.access_chain(pointer, shared, &[index]);
        self.coherent_store(pointer, value, StorageClass::Workgroup);
    }

    fn native_copy_scalar(&mut self, guest: u32, address: u32, site: u32) {
        // Cross-span, permission and alignment misses retain each original
        // component's fault and zero-filled partial shared-memory result.
        let result = self.native.as_ref().unwrap().cb_result;
        for component in 0..4u32 {
            self.module.store(result, self.zero);
            let offset = self.native_u64(u64::from(component * 4));
            let at = self.native_add(guest, offset);
            let physical = self.native_resolve(at, 4, ACCESS_READ, site);
            let zero = self.native_u64(0);
            let resident = spv_binary!(self.module, OpINotEqual, self.bool_ty, physical, zero);
            let mask = self.native_u64(3);
            let ty = self.native.as_ref().unwrap().uint64;
            let alignment = spv_binary!(self.module, OpBitwiseAnd, ty, physical, mask);
            let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, zero);
            let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, resident, aligned);
            let bad = spv_unary!(self.module, OpLogicalNot, self.bool_ty, aligned);
            let bad = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, resident, bad);
            let fault = self.module.id();
            let checked = self.module.id();
            self.module.selection_merge(checked);
            self.module.branch_cond(bad, fault, checked);
            self.module.label_id(fault);
            self.native_fault(at, 4, ACCESS_READ, site);
            self.module.branch(checked);
            self.module.label_id(checked);
            let read = self.module.id();
            let read_done = self.module.id();
            self.module.selection_merge(read_done);
            self.module.branch_cond(valid, read, read_done);
            self.module.label_id(read);
            let value = self.native_read32(physical);
            self.module.store(result, value);
            self.module.branch(read_done);
            self.module.label_id(read_done);
            let value = self.module.load(self.uint_ty, result);
            self.native_copy_store(address, component, value);
        }
    }
}
