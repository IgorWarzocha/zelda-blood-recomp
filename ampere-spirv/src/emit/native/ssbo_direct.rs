//! Host-qualified SSBO Direct BDA lowering.
//!
//! At shader entry, loads the host-published `MemorySpan` hint array (one 32-byte
//! row per `Analysis::ssbo_hint_slots` entry) into wave-uniform SGPRs. Eligible
//! global loads, stores, and atomics check bounds + alignment in straight-line
//! wave-uniform or subgroup-voted logic and address physical GPU memory directly
//! without per-op page-table walks or `s_and_saveexec_b32` fault diamonds. Any
//! out-of-bounds, unaligned, or invalidated slot falls back to the exact original
//! page-table walk + `native_fault` path.
use super::*;
use crate::instruction::Word;
use rspirv2::operand::{IdRef, IdScope};

#[derive(Clone, Copy)]
pub(super) struct SsboHintIds {
    /// Guest base VA (`u64`), or `0` if every consumer of this slot uses `direct_ur_base`.
    pub guest: u32,
    /// Host physical BDA (`u64`).
    pub physical: u32,
    /// Low 32 bits of `physical` (for fast alignment checks).
    pub phys_lo32: u32,
    /// Byte length (`u32`) when `ACCESS_READ` is granted, else `0`.
    pub len_r: u32,
    /// Byte length (`u32`) when `ACCESS_WRITE` is granted, else `0`.
    pub len_w: u32,
    /// Byte length (`u32`) when both `ACCESS_READ | ACCESS_WRITE` are granted, else `0`.
    pub len_rw: u32,
}

impl Gen {
    pub(super) fn native_ssbo_hints_open(&mut self) {
        let Some(native) = self.native.as_ref() else {
            return;
        };
        if native.fault_capture.is_some() || native.ssbo_hint_slots.is_empty() {
            return;
        }
        let slot_count = native.ssbo_hint_slots.len();
        let mut needs_guest = vec![false; slot_count];
        for target in &native.ssbo_direct_targets {
            if !target.direct_ur_base {
                needs_guest[usize::from(target.hint_index)] = true;
            }
        }
        let uint64 = native.uint64;
        let zero64 = self.native_u64(0);
        let hint_bda = self.native_root64(ROOT_HINTS_WORD);
        let hint_count = self.native_root32(ROOT_HINT_COUNT_WORD);
        let has_bda = spv_binary!(self.module, OpINotEqual, self.bool_ty, hint_bda, zero64);
        let required = self.uconst(slot_count as u32);
        let has_count = spv_binary!(
            self.module,
            OpUGreaterThanEqual,
            self.bool_ty,
            hint_count,
            required
        );
        let has_hints = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, has_bda, has_count);

        let load_blk = self.module.id();
        let zero_blk = self.module.id();
        let merge_blk = self.module.id();
        self.module.selection_merge(merge_blk);
        self.module.branch_cond(has_hints, load_blk, zero_blk);

        self.module.label_id(load_blk);
        let mut loaded = Vec::with_capacity(slot_count);
        for (i, &need_guest) in needs_guest.iter().enumerate() {
            let row_off = (i * MEMORY_SPAN_WORDS * 4) as u64;
            let row_addr = if row_off == 0 {
                hint_bda
            } else {
                let off = self.native_u64(row_off);
                self.native_add(hint_bda, off)
            };
            let guest = if need_guest {
                self.native_metadata64(row_addr)
            } else {
                0
            };
            let off8 = self.native_u64(8);
            let phys_addr = self.native_add(row_addr, off8);
            let physical = self.native_metadata64(phys_addr);
            let off16 = self.native_u64(16);
            let bytes_addr = self.native_add(row_addr, off16);
            let bytes_lo = self.native_metadata32(bytes_addr);
            let off24 = self.native_u64(24);
            let access_addr = self.native_add(row_addr, off24);
            let access = self.native_metadata32(access_addr);
            loaded.push((guest, physical, bytes_lo, access));
        }
        let load_exit = self.module.current_block();
        self.module.branch(merge_blk);

        self.module.label_id(zero_blk);
        let zero_exit = self.module.current_block();
        self.module.branch(merge_blk);

        self.module.label_id(merge_blk);
        // Emit all `OpPhi` instructions at the top of `merge_blk` before any
        // non-`OpPhi` instructions (SPIR-V validation rule for multi-slot hints).
        let mut merged = Vec::with_capacity(slot_count);
        for (i, (l_guest, l_phys, l_bytes, l_access)) in loaded.into_iter().enumerate() {
            let guest = if needs_guest[i] {
                spv_result!(
                    self.module,
                    OpPhi,
                    uint64,
                    pair_id_ref_id_ref: [
                        (IdRef::from(l_guest), IdRef::from(load_exit)),
                        (IdRef::from(zero64), IdRef::from(zero_exit)),
                    ]
                    .into_iter()
                    .collect()
                )
            } else {
                0
            };
            let physical = spv_result!(
                self.module,
                OpPhi,
                uint64,
                pair_id_ref_id_ref: [
                    (IdRef::from(l_phys), IdRef::from(load_exit)),
                    (IdRef::from(zero64), IdRef::from(zero_exit)),
                ]
                .into_iter()
                .collect()
            );
            let bytes_lo = spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(l_bytes), IdRef::from(load_exit)),
                    (IdRef::from(self.zero), IdRef::from(zero_exit)),
                ]
                .into_iter()
                .collect()
            );
            let access = spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(l_access), IdRef::from(load_exit)),
                    (IdRef::from(self.zero), IdRef::from(zero_exit)),
                ]
                .into_iter()
                .collect()
            );
            merged.push((guest, physical, bytes_lo, access));
        }

        let mut hints = Vec::with_capacity(slot_count);
        let read_bit = self.uconst(ACCESS_READ);
        let write_bit = self.uconst(ACCESS_WRITE);
        let rw_bits = self.uconst(ACCESS_READ | ACCESS_WRITE);
        for (guest, physical, bytes_lo, access) in merged {
            let r_and = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, access, read_bit);
            let r_ok = spv_binary!(self.module, OpINotEqual, self.bool_ty, r_and, self.zero);
            let len_r = self.module.select(self.uint_ty, r_ok, bytes_lo, self.zero);

            let w_and = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, access, write_bit);
            let w_ok = spv_binary!(self.module, OpINotEqual, self.bool_ty, w_and, self.zero);
            let len_w = self.module.select(self.uint_ty, w_ok, bytes_lo, self.zero);

            let rw_and = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, access, rw_bits);
            let rw_ok = spv_binary!(self.module, OpIEqual, self.bool_ty, rw_and, rw_bits);
            let len_rw = self.module.select(self.uint_ty, rw_ok, bytes_lo, self.zero);

            let phys_lo32 = spv_result!(
                self.module,
                OpUConvert,
                self.uint_ty,
                unsigned_value: IdRef::from(physical)
            );
            hints.push(SsboHintIds {
                guest,
                physical,
                phys_lo32,
                len_r,
                len_w,
                len_rw,
            });
        }
        self.native.as_mut().unwrap().ssbo_hints = hints;
    }

    #[inline]
    pub(super) fn ssbo_direct_target(&self, site: u32) -> Option<SsboDirectTarget> {
        let native = self.native.as_ref()?;
        if native.fault_capture.is_some() || native.ssbo_hints.is_empty() {
            return None;
        }
        let idx = native
            .ssbo_direct_targets
            .binary_search_by_key(&site, |t| t.instruction)
            .ok()?;
        Some(native.ssbo_direct_targets[idx])
    }

    /// Evaluate the Direct BDA fast-path condition and physical address for a
    /// `LDG`/`STG`/`ATOMG`/`RED` instruction targeting a single `c[0]` SSBO slot.
    ///
    /// Returns `Some((wave_fast, direct_phys, precomputed_guest))` where:
    /// - `wave_fast` is a wave-uniform `bool` (`true` iff every active lane is
    ///   in-bounds of the host-qualified contiguous SSBO span AND aligned).
    /// - `direct_phys` is the exact physical BDA (`u64`) valid inside the `wave_fast` arm.
    /// - `precomputed_guest` is `Some(guest_u64)` on Path 3 so the cold arm reuses it
    ///   instead of recomputing; `None` on Paths 1/2 so the hot path skips computing
    ///   the guest address altogether.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn native_ssbo_direct_resolve(
        &mut self,
        target: SsboDirectTarget,
        word: Word,
        atomic: bool,
        width: u32,
        align: u32,
        access: u32,
        guest_address: impl FnOnce(&mut Self) -> Result<u32, Error>,
    ) -> Result<Option<(u32, u32, Option<u32>)>, Error> {
        let hint = self.native.as_ref().unwrap().ssbo_hints[usize::from(target.hint_index)];
        let len = match access {
            ACCESS_READ => hint.len_r,
            ACCESS_WRITE => hint.len_w,
            _ => hint.len_rw,
        };
        let offset = (word.word(1) as i32) >> 8;
        let reg = word.bits(24, 8) as u8;

        // Path 1: Wave-uniform static offset `[UR + RZ + imm]` (0x981/0x986/0x9a8/0x98e).
        if target.direct_ur_base && (atomic || reg == 255) && offset >= 0 {
            let imm = offset as u32;
            let Some(need) = imm.checked_add(width) else {
                return Ok(None);
            };
            let need_id = self.uconst(need);
            let in_bounds =
                spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, len, need_id);
            let wave_fast = if align <= 1 {
                in_bounds
            } else {
                let lo = if imm == 0 {
                    hint.phys_lo32
                } else {
                    let imm_id = self.uconst(imm);
                    spv_binary!(self.module, OpIAdd, self.uint_ty, hint.phys_lo32, imm_id)
                };
                let mask = self.uconst(align - 1);
                let rem = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lo, mask);
                let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, rem, self.zero);
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, in_bounds, aligned)
            };
            let direct_phys = if imm == 0 {
                hint.physical
            } else {
                let imm64 = self.native_u64(u64::from(imm));
                self.native_add(hint.physical, imm64)
            };
            return Ok(Some((wave_fast, direct_phys, None)));
        }

        // Path 2: Direct 32-bit GPR index `[UR + R_idx + imm]` (0x981/0x986).
        if target.direct_ur_base && !atomic && reg != 255 && offset >= 0 {
            let imm = offset as u32;
            let Some(need_minus_one) = imm.checked_add(width - 1) else {
                return Ok(None);
            };
            let r_idx = self.reg(reg);
            // Exclusive upper bound for `r_idx`: `r_idx < adj_limit` iff
            // `imm + r_idx + width <= len` with zero 32-bit wraparound.
            let need_id = self.uconst(need_minus_one);
            let has_room = spv_binary!(self.module, OpUGreaterThan, self.bool_ty, len, need_id);
            let diff = spv_binary!(self.module, OpISub, self.uint_ty, len, need_id);
            let adj_limit = self.module.select(self.uint_ty, has_room, diff, self.zero);
            let in_bounds = spv_binary!(self.module, OpULessThan, self.bool_ty, r_idx, adj_limit);
            let lane_ok = if align <= 1 {
                in_bounds
            } else {
                let base_lo = if imm == 0 {
                    hint.phys_lo32
                } else {
                    let imm_id = self.uconst(imm);
                    spv_binary!(self.module, OpIAdd, self.uint_ty, hint.phys_lo32, imm_id)
                };
                let eff_lo = spv_binary!(self.module, OpIAdd, self.uint_ty, base_lo, r_idx);
                let mask = self.uconst(align - 1);
                let rem = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, eff_lo, mask);
                let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, rem, self.zero);
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, in_bounds, aligned)
            };
            let subgroup = self.uconst(3);
            let wave_fast = spv_result!(
                self.module,
                OpGroupNonUniformAll,
                self.bool_ty,
                execution: IdScope::from(subgroup),
                predicate: IdRef::from(lane_ok)
            );
            let phys_base = if imm == 0 {
                hint.physical
            } else {
                let imm64 = self.native_u64(u64::from(imm));
                self.native_add(hint.physical, imm64)
            };
            let idx64 = self.native_widen(r_idx);
            let direct_phys = self.native_add(phys_base, idx64);
            return Ok(Some((wave_fast, direct_phys, None)));
        }

        // Path 3: General 64-bit guest address (requires `hint.guest` loaded).
        if hint.guest == 0 {
            return Ok(None);
        }
        let guest = guest_address(self)?;
        let uint64 = self.native.as_ref().unwrap().uint64;
        let off = spv_binary!(self.module, OpISub, uint64, guest, hint.guest);
        let width_id = self.uconst(width);
        let has_room = spv_binary!(
            self.module,
            OpUGreaterThanEqual,
            self.bool_ty,
            len,
            width_id
        );
        let width_m1 = self.uconst(width - 1);
        let diff = spv_binary!(self.module, OpISub, self.uint_ty, len, width_m1);
        let excl32 = self.module.select(self.uint_ty, has_room, diff, self.zero);
        let excl64 = self.native_widen(excl32);
        let in_bounds = spv_binary!(self.module, OpULessThan, self.bool_ty, off, excl64);
        let lane_ok = if align <= 1 {
            in_bounds
        } else {
            let guest_lo32 = spv_result!(
                self.module,
                OpUConvert,
                self.uint_ty,
                unsigned_value: IdRef::from(guest)
            );
            let mask = self.uconst(align - 1);
            let rem = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, guest_lo32, mask);
            let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, rem, self.zero);
            spv_binary!(self.module, OpLogicalAnd, self.bool_ty, in_bounds, aligned)
        };
        let subgroup = self.uconst(3);
        let wave_fast = spv_result!(
            self.module,
            OpGroupNonUniformAll,
            self.bool_ty,
            execution: IdScope::from(subgroup),
            predicate: IdRef::from(lane_ok)
        );
        // Inside the `wave_fast` branch `off < excl32 <= u32::MAX`, so narrowing
        // `off` to 32 bits lets RDNA 4 fold `hint.physical` (SGPR) + `off32` (VGPR).
        let off32 = spv_result!(
            self.module,
            OpUConvert,
            self.uint_ty,
            unsigned_value: IdRef::from(off)
        );
        let off64 = self.native_widen(off32);
        let direct_phys = self.native_add(hint.physical, off64);
        Ok(Some((wave_fast, direct_phys, Some(guest))))
    }
}
