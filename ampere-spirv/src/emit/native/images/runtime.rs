//! O(1) direct-indexed runtime descriptor lookup with entry-hoisted pure-SSA flat fallback.
use super::*;
use rspirv2::operand::IdRef;

#[derive(Clone, Copy)]
pub(in crate::emit::native) struct FlatFallback;

impl Gen {
    /// Resolve `(element, policy_opt)` in pure SSA using the entry-hoisted
    /// direct-indexed directory table (`dir[handle - base]`).
    ///
    /// For shaders that cannot receive a legacy flat directory (all canonical
    /// sampled layouts and all shaders without null-slot-eligible constant
    /// sampled handles), emits ONLY the O(1) direct table load with zero
    /// fallback branch or loop. When a legacy flat directory is still possible
    /// (e.g. an unregistered `NullSlot` constant handle 0), uses the
    /// entry-validated `(flat_first, flat_end)` bounds in pure SSA (no
    /// `Function` variables, no per-TEX header reloads).
    pub(super) fn native_runtime_image_lookup(
        &mut self,
        binding: u32,
        _header: lookup::Header,
        handle: u32,
        policy: bool,
    ) -> (u32, Option<u32>) {
        let (is_direct, directory, may_flat, group) = {
            let direct = self
                .native
                .as_ref()
                .unwrap()
                .image_cache
                .direct
                .as_ref()
                .expect("runtime directory opened at shader entry");
            (
                direct.is_direct,
                direct.directory,
                direct.may_flat,
                direct.groups[&binding],
            )
        };
        if !may_flat {
            return self.native_direct_table_lookup(group, handle, policy).0;
        }
        let fast_direct = self.module.id();
        let slow_flat = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(is_direct, fast_direct, slow_flat);

        self.module.label_id(fast_direct);
        let ((fast_elem, fast_pol), fast_exit) =
            self.native_direct_table_lookup(group, handle, policy);
        self.module.branch(done);

        self.module.label_id(slow_flat);
        let ((slow_elem, slow_pol), slow_exit) =
            self.native_flat_ssa_lookup(directory, binding, group, handle, policy, slow_flat);
        self.module.branch(done);

        self.module.label_id(done);
        let element = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(fast_elem), IdRef::from(fast_exit)),
                (IdRef::from(slow_elem), IdRef::from(slow_exit)),
            ]
            .into_iter()
            .collect()
        );
        let retained_policy = match (fast_pol, slow_pol) {
            (Some(fp), Some(sp)) => Some(spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(fp), IdRef::from(fast_exit)),
                    (IdRef::from(sp), IdRef::from(slow_exit)),
                ]
                .into_iter()
                .collect()
            )),
            _ => None,
        };
        (element, retained_policy)
    }

    fn native_direct_table_lookup(
        &mut self,
        group: cache::DirectGroup,
        handle: u32,
        policy: bool,
    ) -> ((u32, Option<u32>), u32) {
        let absent = self.uconst(u32::MAX);
        let mode_mask = self.uconst(crate::interface::ImageMapSlice::MODE_MASK);
        let mode = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, group.len, mode_mask);
        let is_direct_mode = spv_binary!(self.module, OpIEqual, self.bool_ty, mode, self.zero);

        let direct_blk = self.module.id();
        let non_direct_blk = self.module.id();
        let lookup_done = self.module.id();
        self.module.selection_merge(lookup_done);
        self.module
            .branch_cond(is_direct_mode, direct_blk, non_direct_blk);

        // MODE_DIRECT (0x0000_0000): O(1) direct table load (also handles empty table_len == 0).
        self.module.label_id(direct_blk);
        let ((d_elem, d_pol), d_exit) = self.native_direct_indexed_lookup(group, handle, policy);
        self.module.branch(lookup_done);

        // MODE_SINGLETON (0x4000_0000) or MODE_COMPACT (0x8000_0000).
        self.module.label_id(non_direct_blk);
        let singleton_tag = self.uconst(crate::interface::ImageMapSlice::MODE_SINGLETON);
        let is_singleton = spv_binary!(self.module, OpIEqual, self.bool_ty, mode, singleton_tag);
        let singleton_blk = self.module.id();
        let compact_blk = self.module.id();
        let non_direct_done = self.module.id();
        self.module.selection_merge(non_direct_done);
        self.module
            .branch_cond(is_singleton, singleton_blk, compact_blk);

        // MODE_SINGLETON: zero memory loads, inline register compare against group.base.
        self.module.label_id(singleton_blk);
        let ty = self.native.as_ref().unwrap().uint64;
        let matched = spv_binary!(self.module, OpIEqual, self.bool_ty, handle, group.base);
        let addr_lo = spv_result!(
            self.module,
            OpUConvert,
            self.uint_ty,
            unsigned_value: IdRef::from(group.address)
        );
        let s_elem = self.module.select(self.uint_ty, matched, addr_lo, absent);
        let s_pol = policy.then(|| {
            let shift32 = self.native_u64(32);
            let hi = spv_shift!(
                self.module,
                OpShiftRightLogical,
                ty,
                group.address,
                shift32
            );
            let addr_hi = spv_result!(
                self.module,
                OpUConvert,
                self.uint_ty,
                unsigned_value: IdRef::from(hi)
            );
            self.module.select(self.uint_ty, matched, addr_hi, absent)
        });
        self.module.branch(non_direct_done);

        // MODE_COMPACT: pure-SSA binary search over `count = group.len & LEN_MASK` compact entries.
        self.module.label_id(compact_blk);
        let ((c_elem, c_pol), c_exit) =
            self.native_compact_binary_lookup(group, handle, policy, compact_blk);
        self.module.branch(non_direct_done);

        self.module.label_id(non_direct_done);
        let nd_elem = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(s_elem), IdRef::from(singleton_blk)),
                (IdRef::from(c_elem), IdRef::from(c_exit)),
            ]
            .into_iter()
            .collect()
        );
        let nd_pol = match (s_pol, c_pol) {
            (Some(sp), Some(cp)) => Some(spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(sp), IdRef::from(singleton_blk)),
                    (IdRef::from(cp), IdRef::from(c_exit)),
                ]
                .into_iter()
                .collect()
            )),
            _ => None,
        };
        self.module.branch(lookup_done);

        self.module.label_id(lookup_done);
        let elem = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(d_elem), IdRef::from(d_exit)),
                (IdRef::from(nd_elem), IdRef::from(non_direct_done)),
            ]
            .into_iter()
            .collect()
        );
        let pol = match (d_pol, nd_pol) {
            (Some(dp), Some(np)) => Some(spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(dp), IdRef::from(d_exit)),
                    (IdRef::from(np), IdRef::from(non_direct_done)),
                ]
                .into_iter()
                .collect()
            )),
            _ => None,
        };
        ((elem, pol), lookup_done)
    }

    fn native_direct_indexed_lookup(
        &mut self,
        group: cache::DirectGroup,
        handle: u32,
        policy: bool,
    ) -> ((u32, Option<u32>), u32) {
        let absent = self.uconst(u32::MAX);
        let offset = spv_binary!(self.module, OpISub, self.uint_ty, handle, group.base);
        let in_range = spv_binary!(self.module, OpULessThan, self.bool_ty, offset, group.len);
        let fast_load = self.module.id();
        let fast_miss = self.module.id();
        let fast_done = self.module.id();
        self.module.selection_merge(fast_done);
        self.module.branch_cond(in_range, fast_load, fast_miss);

        self.module.label_id(fast_load);
        let ty = self.native.as_ref().unwrap().uint64;
        let wide = self.native_widen(offset);
        let shift = self.native_u64(if group.sampler { 3 } else { 2 });
        let byte_off = spv_shift!(self.module, OpShiftLeftLogical, ty, wide, shift);
        let at = self.native_add(group.address, byte_off);
        let (loaded_elem, loaded_pol) = if policy {
            let pair = self.native_metadata64(at);
            let elem =
                spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(pair));
            let shift32 = self.native_u64(32);
            let hi = spv_shift!(self.module, OpShiftRightLogical, ty, pair, shift32);
            let pol =
                spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(hi));
            (elem, Some(pol))
        } else {
            (self.native_metadata32(at), None)
        };
        self.module.branch(fast_done);

        self.module.label_id(fast_miss);
        self.module.branch(fast_done);

        self.module.label_id(fast_done);
        let elem = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(loaded_elem), IdRef::from(fast_load)),
                (IdRef::from(absent), IdRef::from(fast_miss)),
            ]
            .into_iter()
            .collect()
        );
        let pol = loaded_pol.map(|loaded_pol| {
            spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(loaded_pol), IdRef::from(fast_load)),
                    (IdRef::from(absent), IdRef::from(fast_miss)),
                ]
                .into_iter()
                .collect()
            )
        });
        ((elem, pol), fast_done)
    }

    fn native_compact_binary_lookup(
        &mut self,
        group: cache::DirectGroup,
        handle: u32,
        policy: bool,
        entry_label: u32,
    ) -> ((u32, Option<u32>), u32) {
        let absent = self.uconst(u32::MAX);
        let len_mask = self.uconst(crate::interface::ImageMapSlice::LEN_MASK);
        let count = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, group.len, len_mask);
        let ty = self.native.as_ref().unwrap().uint64;
        let shift = self.native_u64(if group.sampler { 3 } else { 2 });

        let head = self.module.id();
        let body = self.module.id();
        let found = self.module.id();
        let step = self.module.id();
        let checked = self.module.id();
        let next = self.module.id();
        let loop_done = self.module.id();

        let next_lo = self.module.id();
        let next_hi = self.module.id();
        let next_elem = self.module.id();
        let next_pol = policy.then(|| self.module.id());

        self.module.branch(head);
        self.module.label_id(head);
        let low = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(self.zero), IdRef::from(entry_label)),
                (IdRef::from(next_lo), IdRef::from(next)),
            ]
            .into_iter()
            .collect()
        );
        let high = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(count), IdRef::from(entry_label)),
                (IdRef::from(next_hi), IdRef::from(next)),
            ]
            .into_iter()
            .collect()
        );
        let elem = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(absent), IdRef::from(entry_label)),
                (IdRef::from(next_elem), IdRef::from(next)),
            ]
            .into_iter()
            .collect()
        );
        let pol = next_pol.map(|np| {
            spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(absent), IdRef::from(entry_label)),
                    (IdRef::from(np), IdRef::from(next)),
                ]
                .into_iter()
                .collect()
            )
        });
        let more = spv_binary!(self.module, OpULessThan, self.bool_ty, low, high);
        self.module.loop_merge(loop_done, next);
        self.module.branch_cond(more, body, loop_done);

        self.module.label_id(body);
        let distance = spv_binary!(self.module, OpISub, self.uint_ty, high, low);
        let half = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            distance,
            self.one
        );
        let middle = spv_binary!(self.module, OpIAdd, self.uint_ty, low, half);
        let wide_mid = self.native_widen(middle);
        let byte_off = spv_shift!(self.module, OpShiftLeftLogical, ty, wide_mid, shift);
        let at = self.native_add(group.address, byte_off);
        let (key, loaded_pol) = if policy {
            let pair = self.native_metadata64(at);
            let k = spv_result!(
                self.module,
                OpUConvert,
                self.uint_ty,
                unsigned_value: IdRef::from(pair)
            );
            let shift32 = self.native_u64(32);
            let hi = spv_shift!(self.module, OpShiftRightLogical, ty, pair, shift32);
            let p = spv_result!(
                self.module,
                OpUConvert,
                self.uint_ty,
                unsigned_value: IdRef::from(hi)
            );
            (k, Some(p))
        } else {
            (self.native_metadata32(at), None)
        };
        let equal = spv_binary!(self.module, OpIEqual, self.bool_ty, key, handle);
        self.module.selection_merge(checked);
        self.module.branch_cond(equal, found, step);

        self.module.label_id(found);
        self.module.branch(checked);

        self.module.label_id(step);
        let before = spv_binary!(self.module, OpULessThan, self.bool_ty, key, handle);
        let after = spv_binary!(self.module, OpIAdd, self.uint_ty, middle, self.one);
        let s_lo = self.module.select(self.uint_ty, before, after, low);
        let s_hi = self.module.select(self.uint_ty, before, high, middle);
        self.module.branch(checked);

        self.module.label_id(checked);
        self.module.emit(rspirv2::core::inst::OpPhi {
            id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
            id_result: rspirv2::operand::IdResult::from(next_lo),
            pair_id_ref_id_ref: [
                (IdRef::from(high), IdRef::from(found)),
                (IdRef::from(s_lo), IdRef::from(step)),
            ]
            .into_iter()
            .collect(),
        });
        self.module.emit(rspirv2::core::inst::OpPhi {
            id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
            id_result: rspirv2::operand::IdResult::from(next_hi),
            pair_id_ref_id_ref: [
                (IdRef::from(high), IdRef::from(found)),
                (IdRef::from(s_hi), IdRef::from(step)),
            ]
            .into_iter()
            .collect(),
        });
        self.module.emit(rspirv2::core::inst::OpPhi {
            id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
            id_result: rspirv2::operand::IdResult::from(next_elem),
            pair_id_ref_id_ref: [
                (IdRef::from(middle), IdRef::from(found)),
                (IdRef::from(elem), IdRef::from(step)),
            ]
            .into_iter()
            .collect(),
        });
        if let (Some(np), Some(fp), Some(cur_p)) = (next_pol, loaded_pol, pol) {
            self.module.emit(rspirv2::core::inst::OpPhi {
                id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
                id_result: rspirv2::operand::IdResult::from(np),
                pair_id_ref_id_ref: [
                    (IdRef::from(fp), IdRef::from(found)),
                    (IdRef::from(cur_p), IdRef::from(step)),
                ]
                .into_iter()
                .collect(),
            });
        }
        self.module.branch(next);

        self.module.label_id(next);
        self.module.branch(head);

        self.module.label_id(loop_done);
        ((elem, pol), loop_done)
    }

    fn native_flat_ssa_lookup(
        &mut self,
        directory: u32,
        binding: u32,
        group: cache::DirectGroup,
        handle: u32,
        policy: bool,
        entry_label: u32,
    ) -> ((u32, Option<u32>), u32) {
        let absent = self.uconst(u32::MAX);
        let expected_binding = self.uconst(binding);
        let count = spv_binary!(
            self.module,
            OpISub,
            self.uint_ty,
            group.flat_end,
            group.flat_first
        );
        let ty = self.native.as_ref().unwrap().uint64;
        let stride = self.native_u64(16);

        let head = self.module.id();
        let body = self.module.id();
        let found = self.module.id();
        let step = self.module.id();
        let checked = self.module.id();
        let next = self.module.id();
        let loop_done = self.module.id();

        let next_lo = self.module.id();
        let next_hi = self.module.id();
        let next_elem = self.module.id();
        let next_pol = policy.then(|| self.module.id());

        self.module.branch(head);
        self.module.label_id(head);
        let low = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(group.flat_first), IdRef::from(entry_label)),
                (IdRef::from(next_lo), IdRef::from(next)),
            ]
            .into_iter()
            .collect()
        );
        let high = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(group.flat_end), IdRef::from(entry_label)),
                (IdRef::from(next_hi), IdRef::from(next)),
            ]
            .into_iter()
            .collect()
        );
        let elem = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(absent), IdRef::from(entry_label)),
                (IdRef::from(next_elem), IdRef::from(next)),
            ]
            .into_iter()
            .collect()
        );
        let pol = next_pol.map(|np| {
            spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(absent), IdRef::from(entry_label)),
                    (IdRef::from(np), IdRef::from(next)),
                ]
                .into_iter()
                .collect()
            )
        });
        let more = spv_binary!(self.module, OpULessThan, self.bool_ty, low, high);
        self.module.loop_merge(loop_done, next);
        self.module.branch_cond(more, body, loop_done);

        self.module.label_id(body);
        let distance = spv_binary!(self.module, OpISub, self.uint_ty, high, low);
        let half = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            distance,
            self.one
        );
        let middle = spv_binary!(self.module, OpIAdd, self.uint_ty, low, half);
        let wide_mid = self.native_widen(middle);
        let row_off = spv_binary!(self.module, OpIMul, ty, wide_mid, stride);
        let row_addr = self.native_add(directory, row_off);
        let key = self.native_metadata32(row_addr);
        let equal = spv_binary!(self.module, OpIEqual, self.bool_ty, key, handle);
        self.module.selection_merge(checked);
        self.module.branch_cond(equal, found, step);

        self.module.label_id(found);
        let at_word = |this: &mut Self, base, byte| {
            let offset = this.native_u64(byte);
            let addr = this.native_add(base, offset);
            this.native_metadata32(addr)
        };
        let row_binding = at_word(self, row_addr, 4);
        let row_match =
            spv_binary!(self.module, OpIEqual, self.bool_ty, row_binding, expected_binding);
        let row_elem = at_word(self, row_addr, 8);
        let f_elem = self.module.select(self.uint_ty, row_match, row_elem, absent);
        let f_pol = policy.then(|| {
            let row_pol = at_word(self, row_addr, u64::from(SAMPLER_POLICY_MAP_WORD) * 4);
            self.module.select(self.uint_ty, row_match, row_pol, absent)
        });
        self.module.branch(checked);

        self.module.label_id(step);
        let before = spv_binary!(self.module, OpULessThan, self.bool_ty, key, handle);
        let after = spv_binary!(self.module, OpIAdd, self.uint_ty, middle, self.one);
        let s_lo = self.module.select(self.uint_ty, before, after, low);
        let s_hi = self.module.select(self.uint_ty, before, high, middle);
        self.module.branch(checked);

        self.module.label_id(checked);
        self.module.emit(rspirv2::core::inst::OpPhi {
            id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
            id_result: rspirv2::operand::IdResult::from(next_lo),
            pair_id_ref_id_ref: [
                (IdRef::from(high), IdRef::from(found)),
                (IdRef::from(s_lo), IdRef::from(step)),
            ]
            .into_iter()
            .collect(),
        });
        self.module.emit(rspirv2::core::inst::OpPhi {
            id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
            id_result: rspirv2::operand::IdResult::from(next_hi),
            pair_id_ref_id_ref: [
                (IdRef::from(high), IdRef::from(found)),
                (IdRef::from(s_hi), IdRef::from(step)),
            ]
            .into_iter()
            .collect(),
        });
        self.module.emit(rspirv2::core::inst::OpPhi {
            id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
            id_result: rspirv2::operand::IdResult::from(next_elem),
            pair_id_ref_id_ref: [
                (IdRef::from(f_elem), IdRef::from(found)),
                (IdRef::from(elem), IdRef::from(step)),
            ]
            .into_iter()
            .collect(),
        });
        if let (Some(np), Some(fp), Some(cur_p)) = (next_pol, f_pol, pol) {
            self.module.emit(rspirv2::core::inst::OpPhi {
                id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
                id_result: rspirv2::operand::IdResult::from(np),
                pair_id_ref_id_ref: [
                    (IdRef::from(fp), IdRef::from(found)),
                    (IdRef::from(cur_p), IdRef::from(step)),
                ]
                .into_iter()
                .collect(),
            });
        }
        self.module.branch(next);

        self.module.label_id(next);
        self.module.branch(head);

        self.module.label_id(loop_done);
        let valid = spv_binary!(self.module, OpULessThan, self.bool_ty, elem, count);
        let slow_elem = self.module.select(self.uint_ty, valid, elem, absent);
        let slow_pol = pol.map(|p| self.module.select(self.uint_ty, valid, p, absent));
        ((slow_elem, slow_pol), loop_done)
    }

    pub(in crate::emit) fn native_image_flat_fallback_emit(&mut self) {
        let _ = self
            .native
            .as_ref()
            .and_then(|native| native.image_flat_fallback);
    }
}
