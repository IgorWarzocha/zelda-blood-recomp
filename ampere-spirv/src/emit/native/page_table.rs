//! 2-level GPU page table walk (`16 MiB` L1 large fast-path, `4 KiB` L2 leaves).
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::FunctionControl;
use rspirv2::operand::IdRef;

#[derive(Clone, Copy)]
pub(super) struct Lookup {
    pub(super) function: u32,
    signature: u32,
}

/// Count emitted global memory lookup sites. Modules with `>= 4` share a single
/// compact `DontInline` walk helper; smaller modules inline the walk directly.
pub(super) fn should_outline(guest: &Guest) -> bool {
    let mut accesses = 0usize;
    for word in &guest.words {
        match word.opcode() {
            0x381 | 0x981 | 0x386 | 0x986 => accesses += 1,
            0xfae => accesses += 2,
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
    pub(super) fn native_page_table_resolve(&mut self, guest: u32, bytes: u32, access: u32) -> u32 {
        let l1_bda = self.native_root64(ROOT_MEMORY_WORD);
        let l1_count = self.native_root32(1);
        let bytes = self.uconst(bytes);
        let access = self.uconst(access);
        let n = self.native.as_ref().unwrap();
        if let Some(lookup) = n.page_table_lookup {
            let ty = n.uint64;
            self.module.call(
                ty,
                lookup.function,
                &[l1_bda, l1_count, guest, bytes, access],
            )
        } else {
            self.native_page_table_lookup(l1_bda, l1_count, guest, bytes, access)
        }
    }

    /// Called after main closes. Only parameters and module constants/types
    /// appear here; entry-root snapshot SSA does not dominate it.
    pub(in crate::emit) fn native_page_table_emit(&mut self) {
        let Some(lookup) = self
            .native
            .as_ref()
            .and_then(|native| native.page_table_lookup)
        else {
            return;
        };
        let ty = self.native.as_ref().unwrap().uint64;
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
        let result = self.native_page_table_lookup(l1_bda, l1_count, guest, bytes, access);
        self.module.emit(OpReturnValue {
            value: IdRef::from(result),
        });
        self.module.function_end();
    }

    /// Branchless pure-SSA uniform 2-level page-table walk.
    /// Every L1 slot (plus one sentinel slot at `l1_count`) holds a valid
    /// 4 KiB-aligned L2 leaf BDA; unmapped/OOB slots point to a shared zeroed
    /// L2 leaf so zero control-flow diamonds are needed per memory access.
    pub(super) fn native_page_table_lookup(
        &mut self,
        l1_bda: u32,
        l1_count: u32,
        guest: u32,
        bytes: u32,
        access: u32,
    ) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        let zero64 = self.native_u64(0);
        let shift_24 = self.native_u64(24);
        let shift_3 = self.native_u64(3);
        let addr_mask = self.native_u64(!0xFFFu64);
        let literal_bytes = self.uint_literal(bytes);
        // Callers with naturally aligned / single-page proofs pass `bytes == 1`.
        // Computing `bytes == 1` explicitly lets RADV constant-fold away the
        // intra-page range check immediately upon inlining the lookup helper.
        let single_byte = literal_bytes
            .is_none()
            .then(|| spv_binary!(self.module, OpIEqual, self.bool_ty, bytes, self.one));
        let need_flags = if let Some(a) = self.uint_literal(access) {
            self.uconst((a << 2) | (PTE_VALID as u32))
        } else {
            let two32 = self.uconst(2);
            let shifted = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, access, two32);
            let valid32 = self.uconst(PTE_VALID as u32);
            spv_binary!(self.module, OpBitwiseOr, self.uint_ty, shifted, valid32)
        };

        // 1. l1_idx = min(guest >> 24, u64(l1_count)); OOB clamps to sentinel slot -> zero leaf.
        let l1_raw = spv_shift!(self.module, OpShiftRightLogical, ty, guest, shift_24);
        let l1_limit = self.native_widen(l1_count);
        let in_range = spv_binary!(self.module, OpULessThan, self.bool_ty, l1_raw, l1_limit);
        let l1_idx = self.module.select(ty, in_range, l1_raw, l1_limit);

        // 2. Always-valid L1 load -> 4 KiB-aligned L2 leaf BDA.
        let l1_byte_off = spv_shift!(self.module, OpShiftLeftLogical, ty, l1_idx, shift_3);
        let l1_entry_addr = self.native_add(l1_bda, l1_byte_off);
        let l2_bda = self.native_metadata64(l1_entry_addr);

        // 3. Always-valid L2 4 KiB leaf load: ((guest >> 12) & 0xfff) << 3 == (guest_lo32 >> 9) & 0x7ff8.
        let guest_lo32 =
            spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(guest));
        let shift_9 = self.uconst(9);
        let l2_shifted = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            guest_lo32,
            shift_9
        );
        let l2_off_mask = self.uconst(0x7FF8);
        let l2_byte_off_32 = spv_binary!(
            self.module,
            OpBitwiseAnd,
            self.uint_ty,
            l2_shifted,
            l2_off_mask
        );
        let l2_byte_off = self.native_widen(l2_byte_off_32);
        let l2_entry_addr = self.native_add(l2_bda, l2_byte_off);
        let l2 = self.native_metadata64(l2_entry_addr);

        // 4. Combined PTE_VALID + permission + intra-page fit check.
        let l2_lo32 =
            spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(l2));
        let l2_flags = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, l2_lo32, need_flags);
        let perm_4k = spv_binary!(self.module, OpIEqual, self.bool_ty, l2_flags, need_flags);
        let mask_4k = self.uconst(0xFFF);
        let off_4k_32 = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, guest_lo32, mask_4k);
        let ok_4k = match literal_bytes {
            Some(1) => perm_4k,
            Some(b) if b <= 0x1000 => {
                let limit = self.uconst(0x1000 - b);
                let fits = spv_binary!(
                    self.module,
                    OpULessThanEqual,
                    self.bool_ty,
                    off_4k_32,
                    limit
                );
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, fits, perm_4k)
            }
            _ => {
                let size_4k = self.uconst(0x1000);
                let limit = spv_binary!(self.module, OpISub, self.uint_ty, size_4k, bytes);
                let within = spv_binary!(
                    self.module,
                    OpULessThanEqual,
                    self.bool_ty,
                    off_4k_32,
                    limit
                );
                let fits = match single_byte {
                    Some(one) => spv_binary!(self.module, OpLogicalOr, self.bool_ty, one, within),
                    None => within,
                };
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, fits, perm_4k)
            }
        };
        // L2 base is 4 KiB aligned (low 12 bits clear), so bitwise OR avoids 64-bit carry.
        let base_4k = spv_binary!(self.module, OpBitwiseAnd, ty, l2, addr_mask);
        let off_4k = self.native_widen(off_4k_32);
        let phys_4k = spv_binary!(self.module, OpBitwiseOr, ty, base_4k, off_4k);
        self.module.select(ty, ok_4k, phys_4k, zero64)
    }
}
