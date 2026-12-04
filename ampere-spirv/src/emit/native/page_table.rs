//! 1-level sparse flat GPU page table walk (`4 KiB` leaves, single memory load).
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
        let pt_bda = self.native_root64(ROOT_MEMORY_WORD);
        let page_count = self.native_root32(1);
        let bytes = self.uconst(bytes);
        let access = self.uconst(access);
        let n = self.native.as_ref().unwrap();
        if let Some(lookup) = n.page_table_lookup {
            let ty = n.uint64;
            self.module.call(
                ty,
                lookup.function,
                &[pt_bda, page_count, guest, bytes, access],
            )
        } else {
            self.native_page_table_lookup(pt_bda, page_count, guest, bytes, access)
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
        let pt_bda = self.module.parameter(ty);
        let page_count = self.module.parameter(self.uint_ty);
        let guest = self.module.parameter(ty);
        let bytes = self.module.parameter(self.uint_ty);
        let access = self.module.parameter(self.uint_ty);
        self.module.label();
        let result = self.native_page_table_lookup(pt_bda, page_count, guest, bytes, access);
        self.module.emit(OpReturnValue {
            value: IdRef::from(result),
        });
        self.module.function_end();
    }

    /// Branchless pure-SSA 1-level flat page-table lookup.
    /// Every slot in `[0 .. page_count]` (including the sentinel at `page_count`)
    /// is backed by real physical memory (`zero_slab` for unmapped ranges), so
    /// one read resolves the 4 KiB PTE with zero dependent L1->L2 stalls.
    pub(super) fn native_page_table_lookup(
        &mut self,
        pt_bda: u32,
        page_count: u32,
        guest: u32,
        bytes: u32,
        access: u32,
    ) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        let zero64 = self.native_u64(0);
        let shift_12 = self.native_u64(12);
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

        // 1. page_idx = min(guest >> 12, u64(page_count)); OOB clamps to zero sentinel.
        let page_raw = spv_shift!(self.module, OpShiftRightLogical, ty, guest, shift_12);
        let page_limit = self.native_widen(page_count);
        let in_range = spv_binary!(self.module, OpULessThan, self.bool_ty, page_raw, page_limit);
        let page_idx = self.module.select(ty, in_range, page_raw, page_limit);

        // 2. Single 4 KiB PTE load from flat sparse page table.
        let byte_off = spv_shift!(self.module, OpShiftLeftLogical, ty, page_idx, shift_3);
        let entry_addr = self.native_add(pt_bda, byte_off);
        let pte = self.native_metadata64(entry_addr);

        // 3. Combined PTE_VALID + permission + intra-page fit check.
        let pte_lo32 =
            spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(pte));
        let pte_flags = spv_binary!(
            self.module,
            OpBitwiseAnd,
            self.uint_ty,
            pte_lo32,
            need_flags
        );
        let perm_4k = spv_binary!(self.module, OpIEqual, self.bool_ty, pte_flags, need_flags);
        let guest_lo32 =
            spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(guest));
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
        // PTE base is 4 KiB aligned (low 12 bits clear), so bitwise OR avoids 64-bit carry.
        let base_4k = spv_binary!(self.module, OpBitwiseAnd, ty, pte, addr_mask);
        let off_4k = self.native_widen(off_4k_32);
        let phys_4k = spv_binary!(self.module, OpBitwiseOr, ty, base_4k, off_4k);
        self.module.select(ty, ok_4k, phys_4k, zero64)
    }
}
