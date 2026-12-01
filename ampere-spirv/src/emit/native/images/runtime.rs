//! O(1) direct-indexed runtime descriptor lookup with shared flat fallback.
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::{FunctionControl, StorageClass};
use rspirv2::operand::IdRef;

#[derive(Clone, Copy)]
pub(in crate::emit::native) struct FlatFallback {
    function: u32,
    signature: u32,
}

impl Gen {
    /// Resolve `(element, policy_opt)` in pure SSA using the entry-hoisted
    /// direct-indexed directory table (`dir[handle - base]`). Falls back to
    /// one shared `DontInline` helper only for flat / null-checked directories.
    pub(super) fn native_runtime_image_lookup(
        &mut self,
        binding: u32,
        header: lookup::Header,
        handle: u32,
        policy: bool,
    ) -> (u32, Option<u32>) {
        let (is_direct, group) = {
            let direct = self
                .native
                .as_ref()
                .unwrap()
                .image_cache
                .direct
                .as_ref()
                .expect("runtime directory opened at shader entry");
            (direct.is_direct, direct.groups[&binding])
        };
        let absent = self.uconst(u32::MAX);
        let fast_direct = self.module.id();
        let slow_flat = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(is_direct, fast_direct, slow_flat);

        // Hot path: O(1) bounds-checked direct table lookup.
        self.module.label_id(fast_direct);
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
        let fast_elem = spv_result!(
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
        let fast_pol = loaded_pol.map(|loaded_pol| {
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
        self.module.branch(done);

        // Cold path: legacy flat / null-checked directory binary search.
        self.module.label_id(slow_flat);
        let packed = self.native_image_flat_fallback_call(binding, header, handle);
        let slow_elem =
            spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(packed));
        let slow_pol = if policy {
            let shift32 = self.native_u64(32);
            let hi = spv_shift!(self.module, OpShiftRightLogical, ty, packed, shift32);
            Some(spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(hi)))
        } else {
            None
        };
        self.module.branch(done);

        self.module.label_id(done);
        let element = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(fast_elem), IdRef::from(fast_done)),
                (IdRef::from(slow_elem), IdRef::from(slow_flat)),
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
                    (IdRef::from(fp), IdRef::from(fast_done)),
                    (IdRef::from(sp), IdRef::from(slow_flat)),
                ]
                .into_iter()
                .collect()
            )),
            _ => None,
        };
        (element, retained_policy)
    }

    fn native_image_flat_fallback_call(
        &mut self,
        binding: u32,
        header: lookup::Header,
        handle: u32,
    ) -> u32 {
        let fallback = if let Some(fallback) = self.native.as_ref().unwrap().image_flat_fallback {
            fallback
        } else {
            let ty = self.native.as_ref().unwrap().uint64;
            let fallback = FlatFallback {
                function: self.module.id(),
                signature: self.module.type_function_params(
                    ty,
                    &[
                        ty,
                        self.uint_ty,
                        self.uint_ty,
                        self.uint_ty,
                        self.uint_ty,
                        self.uint_ty,
                        self.uint_ty,
                        self.uint_ty,
                    ],
                ),
            };
            self.native.as_mut().unwrap().image_flat_fallback = Some(fallback);
            fallback
        };
        let directory = self.native_root64(ROOT_IMAGES_WORD);
        let total = self.native_root32(2);
        let binding = self.uconst(binding);
        let index = self.uconst(header.index);
        let groups = self.uconst(header.groups);
        let (is_runtime, count_bound) = match header.count {
            lookup::Count::Exact(expected) => (self.zero, self.uconst(expected)),
            lookup::Count::Runtime { maximum } => (self.one, self.uconst(maximum)),
        };
        let ty = self.native.as_ref().unwrap().uint64;
        self.module.call(
            ty,
            fallback.function,
            &[
                directory,
                total,
                binding,
                index,
                groups,
                is_runtime,
                count_bound,
                handle,
            ],
        )
    }

    pub(in crate::emit) fn native_image_flat_fallback_emit(&mut self) {
        let Some(fallback) = self
            .native
            .as_ref()
            .and_then(|native| native.image_flat_fallback)
        else {
            return;
        };
        let ty = self.native.as_ref().unwrap().uint64;
        let p32 = self.module.type_pointer(StorageClass::Function, self.uint_ty);
        self.module.function_control(
            fallback.function,
            ty,
            fallback.signature,
            FunctionControl::DontInline,
        );
        let directory = self.module.parameter(ty);
        let total = self.module.parameter(self.uint_ty);
        let binding = self.module.parameter(self.uint_ty);
        let index = self.module.parameter(self.uint_ty);
        let groups = self.module.parameter(self.uint_ty);
        let is_runtime = self.module.parameter(self.uint_ty);
        let count_bound = self.module.parameter(self.uint_ty);
        let handle = self.module.parameter(self.uint_ty);
        self.module.label();

        let lo_var = self.module.fn_var(p32);
        let hi_var = self.module.fn_var(p32);
        let elem_var = self.module.fn_var(p32);
        let pol_var = self.module.fn_var(p32);
        let absent = self.uconst(u32::MAX);
        self.module.store(elem_var, absent);
        self.module.store(pol_var, absent);

        let zero64 = self.native_u64(0);
        let enough = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, total, groups);
        let present = spv_binary!(self.module, OpINotEqual, self.bool_ty, directory, zero64);
        let valid_dir = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, enough, present);
        let check_flat = self.module.id();
        let done_all = self.module.id();
        self.module.selection_merge(done_all);
        self.module.branch_cond(valid_dir, check_flat, done_all);

        self.module.label_id(check_flat);
        let at_word = |this: &mut Self, base, byte| {
            let offset = this.native_u64(byte);
            let addr = this.native_add(base, offset);
            this.native_metadata32(addr)
        };
        let tag = self.native_metadata32(directory);
        let marker = at_word(self, directory, 4);
        let magic = self.uconst(crate::interface::ImageMapSlice::MAGIC);
        let is_magic = spv_binary!(self.module, OpIEqual, self.bool_ty, tag, magic);
        let is_zero = spv_binary!(self.module, OpIEqual, self.bool_ty, marker, self.zero);
        let segmented = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, is_magic, is_zero);
        let is_flat = spv_unary!(self.module, OpLogicalNot, self.bool_ty, segmented);
        let read_group = self.module.id();
        let done_flat = self.module.id();
        self.module.selection_merge(done_flat);
        self.module.branch_cond(is_flat, read_group, done_flat);

        self.module.label_id(read_group);
        let wide_index = self.native_widen(index);
        let stride = self.native_u64(16);
        let group_off = spv_binary!(self.module, OpIMul, ty, wide_index, stride);
        let group_addr = self.native_add(directory, group_off);
        let actual_binding = self.native_metadata32(group_addr);
        let first = at_word(self, group_addr, 4);
        let end = at_word(self, group_addr, 8);
        let actual_total = at_word(self, group_addr, 12);
        let same_binding = spv_binary!(self.module, OpIEqual, self.bool_ty, actual_binding, binding);
        let same_total = spv_binary!(self.module, OpIEqual, self.bool_ty, actual_total, total);
        let after_headers =
            spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, first, groups);
        let nonempty = spv_binary!(self.module, OpULessThan, self.bool_ty, first, end);
        let within = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, end, total);
        let count = spv_binary!(self.module, OpISub, self.uint_ty, end, first);
        let exact_ok = spv_binary!(self.module, OpIEqual, self.bool_ty, count, count_bound);
        let rt_lo = spv_binary!(self.module, OpUGreaterThan, self.bool_ty, count, self.zero);
        let rt_hi = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, count, count_bound);
        let runtime_ok = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, rt_lo, rt_hi);
        let is_rt = spv_binary!(self.module, OpINotEqual, self.bool_ty, is_runtime, self.zero);
        let count_valid = self.module.select(self.bool_ty, is_rt, runtime_ok, exact_ok);
        let mut shape = same_binding;
        for check in [same_total, after_headers, nonempty, within, count_valid] {
            shape = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, shape, check);
        }
        let search = self.module.id();
        let done_group = self.module.id();
        self.module.selection_merge(done_group);
        self.module.branch_cond(shape, search, done_group);

        self.module.label_id(search);
        self.module.store(lo_var, first);
        self.module.store(hi_var, end);
        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let loop_done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let low = self.module.load(self.uint_ty, lo_var);
        let high = self.module.load(self.uint_ty, hi_var);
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
        let found = self.module.id();
        let step = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(equal, found, step);

        self.module.label_id(found);
        let row_binding = at_word(self, row_addr, 4);
        let row_match = spv_binary!(self.module, OpIEqual, self.bool_ty, row_binding, binding);
        let row_elem = at_word(self, row_addr, 8);
        let row_pol = at_word(self, row_addr, u64::from(SAMPLER_POLICY_MAP_WORD) * 4);
        let elem = self.module.select(self.uint_ty, row_match, row_elem, absent);
        let pol = self.module.select(self.uint_ty, row_match, row_pol, absent);
        self.module.store(elem_var, elem);
        self.module.store(pol_var, pol);
        self.module.store(lo_var, high);
        self.module.branch(checked);

        self.module.label_id(step);
        let before = spv_binary!(self.module, OpULessThan, self.bool_ty, key, handle);
        let after = spv_binary!(self.module, OpIAdd, self.uint_ty, middle, self.one);
        let new_low = self.module.select(self.uint_ty, before, after, low);
        let new_high = self.module.select(self.uint_ty, before, high, middle);
        self.module.store(lo_var, new_low);
        self.module.store(hi_var, new_high);
        self.module.branch(checked);

        self.module.label_id(checked);
        self.module.branch(next);
        self.module.label_id(next);
        self.module.branch(head);

        self.module.label_id(loop_done);
        let elem = self.module.load(self.uint_ty, elem_var);
        let pol = self.module.load(self.uint_ty, pol_var);
        let valid = spv_binary!(self.module, OpULessThan, self.bool_ty, elem, count);
        let bounded_elem = self.module.select(self.uint_ty, valid, elem, absent);
        let bounded_pol = self.module.select(self.uint_ty, valid, pol, absent);
        self.module.store(elem_var, bounded_elem);
        self.module.store(pol_var, bounded_pol);
        self.module.branch(done_group);

        self.module.label_id(done_group);
        self.module.branch(done_flat);

        self.module.label_id(done_flat);
        self.module.branch(done_all);

        self.module.label_id(done_all);
        let final_elem = self.module.load(self.uint_ty, elem_var);
        let final_pol = self.module.load(self.uint_ty, pol_var);
        let packed = self.native_pair(final_elem, final_pol);
        self.module.emit(OpReturnValue {
            value: IdRef::from(packed),
        });
        self.module.function_end();
    }
}
