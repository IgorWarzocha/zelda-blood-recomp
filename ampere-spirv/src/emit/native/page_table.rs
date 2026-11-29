//! 2-level GPU page table walk (`16 MiB` L1 large fast-path, `4 KiB` L2 leaves).
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::{FunctionControl, StorageClass};
use rspirv2::operand::IdRef;

#[derive(Clone, Copy)]
pub(super) struct Lookup {
    function: u32,
    signature: u32,
}

/// Count emitted global memory lookup sites. Modules with `>= 4` share a single
/// compact `DontInline` walk helper; smaller modules inline the walk directly.
pub(super) fn should_outline(guest: &Guest) -> bool {
    let mut accesses = 0usize;
    for word in &guest.words {
        match word.opcode() {
            0x381 | 0x981 | 0x386 | 0x986 => {
                let kind = word.bits(73, 3);
                let words = if kind < 4 { 1 } else { 1 << (kind - 4) };
                accesses += if words > 1 { 1 + words as usize } else { 1 };
            }
            0xfae => accesses += 5,
            0x98e | 0x9a8 | 0x3a8 | 0x3a9 => accesses += 1,
            _ => {}
        }
        if accesses >= 4 {
            return true;
        }
    }
    false
}

pub(super) fn declare(module: &mut Module, uint: u32, uint64: u32) -> Lookup {
    let params = [uint64, uint, uint64, uint, uint];
    Lookup {
        function: module.id(),
        signature: module.type_function_params(uint64, &params),
    }
}

impl Gen {
    pub(super) fn native_page_table_resolve(
        &mut self,
        guest: u32,
        bytes: u32,
        access: u32,
    ) -> u32 {
        let l1_bda = self.native_root64(ROOT_MEMORY_WORD);
        let l1_count = self.native_root32(1);
        let bytes = self.uconst(bytes);
        let access = self.uconst(access);
        let n = self.native.as_ref().unwrap();
        if let Some(lookup) = n.page_table_lookup {
            let ty = n.uint64;
            self.module
                .call(ty, lookup.function, &[l1_bda, l1_count, guest, bytes, access])
        } else {
            let result_var = n.resolved;
            self.native_page_table_lookup(l1_bda, l1_count, guest, bytes, access, result_var)
        }
    }

    /// Called after main closes. Only parameters, helper-local variables and module
    /// constants/types may appear here; entry-root snapshot SSA does not dominate it.
    pub(in crate::emit) fn native_page_table_emit(&mut self) {
        let Some(lookup) = self
            .native
            .as_ref()
            .and_then(|native| native.page_table_lookup)
        else {
            return;
        };
        let ty = self.native.as_ref().unwrap().uint64;
        let ptr64 = self.module.type_pointer(StorageClass::Function, ty);
        self.module.function_control(
            lookup.function,
            ty,
            lookup.signature,
            FunctionControl::DontInline,
        );
        let l1_bda = self.module.parameter(ty);
        let l1_count = self.module.parameter(self.uint_ty);
        let guest = self.module.parameter(ty);
        let bytes = self.module.parameter(self.uint_ty);
        let access = self.module.parameter(self.uint_ty);
        self.module.label();
        let result_var = self.module.fn_var(ptr64);
        let result =
            self.native_page_table_lookup(l1_bda, l1_count, guest, bytes, access, result_var);
        self.module.emit(OpReturnValue {
            value: IdRef::from(result),
        });
        self.module.function_end();
    }

    fn native_page_table_lookup(
        &mut self,
        l1_bda: u32,
        l1_count: u32,
        guest: u32,
        bytes: u32,
        access: u32,
        result_var: u32,
    ) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        let zero64 = self.native_u64(0);
        let shift_24 = self.native_u64(24);
        let shift_12 = self.native_u64(12);
        let shift_3 = self.native_u64(3);
        let two32 = self.uconst(2);
        let valid_mask = self.native_u64(PTE_VALID);
        let large_mask = self.native_u64(PTE_LARGE_16M);
        let addr_mask = self.native_u64(!0xFFFu64);
        let mask_16m = self.native_u64(0x00FF_FFFF);
        let size_16m = self.native_u64(0x0100_0000);
        let mask_4k = self.native_u64(0xFFF);
        let size_4k = self.native_u64(0x1000);

        self.module.store(result_var, zero64);

        // 1. l1_idx = guest >> 24; if l1_idx >= u64(l1_count) -> 0
        let l1_idx = spv_shift!(self.module, OpShiftRightLogical, ty, guest, shift_24);
        let l1_limit = self.native_widen(l1_count);
        let in_range = spv_binary!(self.module, OpULessThan, self.bool_ty, l1_idx, l1_limit);
        let check_l1 = self.module.id();
        let done_all = self.module.id();
        self.module.selection_merge(done_all);
        self.module.branch_cond(in_range, check_l1, done_all);

        // 2. l1 = native_metadata64(l1_bda + (l1_idx << 3)); if (l1 & 1) == 0 -> 0
        self.module.label_id(check_l1);
        let l1_byte_off = spv_shift!(self.module, OpShiftLeftLogical, ty, l1_idx, shift_3);
        let l1_entry_addr = self.native_add(l1_bda, l1_byte_off);
        let l1 = self.native_metadata64(l1_entry_addr);
        let l1_valid_bits = spv_binary!(self.module, OpBitwiseAnd, ty, l1, valid_mask);
        let l1_valid = spv_binary!(self.module, OpINotEqual, self.bool_ty, l1_valid_bits, zero64);
        let decode_l1 = self.module.id();
        let done_l1 = self.module.id();
        self.module.selection_merge(done_l1);
        self.module.branch_cond(l1_valid, decode_l1, done_l1);

        // 3. Check PTE_LARGE_16M vs L2 pointer
        self.module.label_id(decode_l1);
        let l1_large_bits = spv_binary!(self.module, OpBitwiseAnd, ty, l1, large_mask);
        let is_large = spv_binary!(self.module, OpINotEqual, self.bool_ty, l1_large_bits, zero64);
        let large_16m = self.module.id();
        let walk_l2 = self.module.id();
        let done_decode = self.module.id();
        self.module.selection_merge(done_decode);
        self.module.branch_cond(is_large, large_16m, walk_l2);

        // 3a. 16 MiB large entry fast path
        self.module.label_id(large_16m);
        let off_16m = spv_binary!(self.module, OpBitwiseAnd, ty, guest, mask_16m);
        let bytes64_a = self.native_widen(bytes);
        let end_16m = self.native_add(off_16m, bytes64_a);
        let fits_16m = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, end_16m, size_16m);
        let l1_lo32 = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(l1));
        let l1_perm_bits = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, l1_lo32, two32);
        let l1_perm_and = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, l1_perm_bits, access);
        let perm_16m = spv_binary!(self.module, OpIEqual, self.bool_ty, l1_perm_and, access);
        let ok_16m = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, fits_16m, perm_16m);
        let base_16m = spv_binary!(self.module, OpBitwiseAnd, ty, l1, addr_mask);
        let phys_16m = self.native_add(base_16m, off_16m);
        let res_16m = self.module.select(ty, ok_16m, phys_16m, zero64);
        self.module.store(result_var, res_16m);
        self.module.branch(done_decode);

        // 4. L2 4 KiB leaf walk
        self.module.label_id(walk_l2);
        let l2_bda = spv_binary!(self.module, OpBitwiseAnd, ty, l1, addr_mask);
        let l2_shifted = spv_shift!(self.module, OpShiftRightLogical, ty, guest, shift_12);
        let l2_idx = spv_binary!(self.module, OpBitwiseAnd, ty, l2_shifted, mask_4k);
        let l2_byte_off = spv_shift!(self.module, OpShiftLeftLogical, ty, l2_idx, shift_3);
        let l2_entry_addr = self.native_add(l2_bda, l2_byte_off);
        let l2 = self.native_metadata64(l2_entry_addr);
        let l2_valid_bits = spv_binary!(self.module, OpBitwiseAnd, ty, l2, valid_mask);
        let l2_valid = spv_binary!(self.module, OpINotEqual, self.bool_ty, l2_valid_bits, zero64);
        let off_4k = spv_binary!(self.module, OpBitwiseAnd, ty, guest, mask_4k);
        let bytes64_b = self.native_widen(bytes);
        let end_4k = self.native_add(off_4k, bytes64_b);
        let fits_4k = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, end_4k, size_4k);
        let l2_lo32 = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(l2));
        let l2_perm_bits = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, l2_lo32, two32);
        let l2_perm_and = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, l2_perm_bits, access);
        let perm_4k = spv_binary!(self.module, OpIEqual, self.bool_ty, l2_perm_and, access);
        let ok_4k_0 = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, l2_valid, fits_4k);
        let ok_4k = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, ok_4k_0, perm_4k);
        let base_4k = spv_binary!(self.module, OpBitwiseAnd, ty, l2, addr_mask);
        let phys_4k = self.native_add(base_4k, off_4k);
        let res_4k = self.module.select(ty, ok_4k, phys_4k, zero64);
        self.module.store(result_var, res_4k);
        self.module.branch(done_decode);

        self.module.label_id(done_decode);
        self.module.branch(done_l1);

        self.module.label_id(done_l1);
        self.module.branch(done_all);

        self.module.label_id(done_all);
        self.module.load(ty, result_var)
    }
}
