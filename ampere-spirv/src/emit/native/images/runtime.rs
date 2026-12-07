//! O(1) direct-indexed runtime descriptor lookup using entry-hoisted ImageMapSlice v4 headers.
use super::*;
use crate::interface::{
    ROOT_IMAGE_POOL_COUNT_WORD, ROOT_IMAGE_POOL_WORD, ROOT_SAMPLER_POOL_COUNT_WORD,
    ROOT_SAMPLER_POOL_WORD, ROOT_TIC_META_WORD, ROOT_TSC_POLICY_WORD,
};
use rspirv2::operand::IdRef;

impl Gen {
    /// Resolve `(element, policy_opt)` in pure SSA using the entry-hoisted
    /// direct-indexed directory table (`dir[handle - base]`).
    pub(super) fn native_runtime_image_lookup(
        &mut self,
        binding: u32,
        header: lookup::Header,
        handle: u32,
        policy: bool,
    ) -> (u32, Option<u32>) {
        let block = self.module.current_block();
        {
            let native = self.native.as_mut().unwrap();
            if native.image_lookup_block != block {
                native.image_lookup_block = block;
                native.image_lookup_cache.clear();
            } else if let Some(&(_, _, _, elem, pol)) = native
                .image_lookup_cache
                .iter()
                .find(|&&(b, h, p, _, _)| b == binding && h == handle && (p || !policy))
            {
                return (elem, if policy { pol } else { None });
            }
        }
        let group = self
            .native
            .as_ref()
            .unwrap()
            .image_cache
            .direct
            .as_ref()
            .expect("runtime directory opened at shader entry")
            .groups[&binding];
        let result = if matches!(header.count, lookup::Count::Runtime { .. }) {
            self.native_direct_index(group, binding, handle, policy).0
        } else {
            self.native_direct_table_lookup(group, handle, policy).0
        };
        // Record under the post-lookup merge block so subsequent lookups in the
        // same straight-line block (e.g., TXQ + TEX or multi-tap PCF) reuse it.
        let exit_block = self.module.current_block();
        let native = self.native.as_mut().unwrap();
        native.image_lookup_block = exit_block;
        native
            .image_lookup_cache
            .push((binding, handle, policy, result.0, result.1));
        result
    }

    /// Guest id plus the pool slice. An id outside the bound pool is `u32::MAX`,
    /// so the caller's `OpULessThan` rejects it instead of reading the next slice.
    /// Sampled candidates also require `tic_meta[tic]` valid and the binding's scalar.
    fn native_direct_index(
        &mut self,
        group: cache::DirectGroup,
        binding: u32,
        handle: u32,
        policy: bool,
    ) -> ((u32, Option<u32>), u32) {
        let (arrayed, storage, component, shape) = {
            let images = &self.native.as_ref().unwrap().images;
            let image = images.iter().find(|image| image.binding.binding == binding);
            (
                image.is_some_and(|image| image.binding.arrayed),
                image.is_some_and(|image| image.binding.kind == ImageKind::Storage),
                image.map(|image| image.binding.component),
                image.map(|image| image.binding.shape),
            )
        };
        let absent = self.uconst(u32::MAX);
        if group.sampler {
            let count = self.native_root32(ROOT_SAMPLER_POOL_COUNT_WORD);
            let in_range = spv_binary!(self.module, OpULessThan, self.bool_ty, handle, count);
            let hit = self.module.id();
            let miss = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(in_range, hit, miss);
            self.module.label_id(hit);
            let base = self.native_root32(ROOT_SAMPLER_POOL_WORD);
            let two = self.uconst(2);
            let scaled = spv_binary!(self.module, OpIMul, self.uint_ty, handle, two);
            let element = spv_binary!(self.module, OpIAdd, self.uint_ty, base, scaled);
            let pol = if policy {
                Some(self.native_tsc_policy(handle))
            } else {
                None
            };
            let hit_block = self.module.current_block();
            self.module.branch(done);
            self.module.label_id(miss);
            self.module.branch(done);
            self.module.label_id(done);
            let element = spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(element), IdRef::from(hit_block)),
                    (IdRef::from(absent), IdRef::from(miss)),
                ]
                .into_iter()
                .collect()
            );
            let pol = pol.map(|word| {
                spv_result!(
                    self.module,
                    OpPhi,
                    self.uint_ty,
                    pair_id_ref_id_ref: [
                        (IdRef::from(word), IdRef::from(hit_block)),
                        (IdRef::from(self.zero), IdRef::from(miss)),
                    ]
                    .into_iter()
                    .collect()
                )
            });
            return ((element, pol), done);
        }
        let count = self.native_root32(ROOT_IMAGE_POOL_COUNT_WORD);
        let in_range = spv_binary!(self.module, OpULessThan, self.bool_ty, handle, count);
        let hit = self.module.id();
        let miss = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(in_range, hit, miss);
        self.module.label_id(hit);
        let base = self.native_root32(ROOT_IMAGE_POOL_WORD);
        let mut element = spv_binary!(self.module, OpIAdd, self.uint_ty, base, handle);
        if arrayed || storage {
            let slices = self.uconst(if storage { 2 } else { 1 });
            let shift = spv_binary!(self.module, OpIMul, self.uint_ty, count, slices);
            element = spv_binary!(self.module, OpIAdd, self.uint_ty, element, shift);
        }
        if !storage
            && let (Some(component), Some(shape)) = (component, shape)
        {
            element = self.native_tic_meta_match(handle, component, shape, element, absent);
        }
        let hit_block = self.module.current_block();
        self.module.branch(done);
        self.module.label_id(miss);
        self.module.branch(done);
        self.module.label_id(done);
        let element = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(element), IdRef::from(hit_block)),
                (IdRef::from(absent), IdRef::from(miss)),
            ]
            .into_iter()
            .collect()
        );
        ((element, None), done)
    }

    /// `tic_meta` tag: bit 0 valid, bits 1..3 shape (D1=0, D2=1, D3=2, Cube=3),
    /// bits 8..15 scalar (Float=0, Uint=1, Sint=2).
    fn native_tic_meta_match(
        &mut self,
        tic: u32,
        component: Scalar,
        shape: ImageShape,
        element: u32,
        absent: u32,
    ) -> u32 {
        let table = self.native_root64(ROOT_TIC_META_WORD);
        let zero64 = self.native_u64(0);
        let present = spv_binary!(self.module, OpINotEqual, self.bool_ty, table, zero64);
        let hit = self.module.id();
        let miss = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(present, hit, miss);
        self.module.label_id(hit);
        let ty = self.native.as_ref().unwrap().uint64;
        let wide = self.native_widen(tic);
        let shift = self.native_u64(4);
        let byte = spv_shift!(self.module, OpShiftLeftLogical, ty, wide, shift);
        let address = self.native_add(table, byte);
        let tag = self.native_metadata32(address);
        let shape_bits = match shape {
            ImageShape::D1 => 0u32,
            ImageShape::D2 => 1u32,
            ImageShape::D3 => 2u32,
            ImageShape::Cube => 3u32,
            ImageShape::Buffer => 4u32,
        };
        let scalar_bits = match component {
            Scalar::Float => 0u32,
            Scalar::Uint => 1u32,
            Scalar::Sint => 2u32,
        };
        let mask = self.uconst(0xff0f);
        let masked = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, tag, mask);
        let want = self.uconst(1 | (shape_bits << 1) | (scalar_bits << 8));
        let ok = spv_binary!(self.module, OpIEqual, self.bool_ty, masked, want);
        let chosen = self.module.select(self.uint_ty, ok, element, absent);
        let hit_block = self.module.current_block();
        self.module.branch(done);
        self.module.label_id(miss);
        self.module.branch(done);
        self.module.label_id(done);
        spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(chosen), IdRef::from(hit_block)),
                (IdRef::from(absent), IdRef::from(miss)),
            ]
            .into_iter()
            .collect()
        )
    }

    fn native_tsc_policy(&mut self, tsc: u32) -> u32 {
        let table = self.native_root64(ROOT_TSC_POLICY_WORD);
        let zero64 = self.native_u64(0);
        let table_present = spv_binary!(self.module, OpINotEqual, self.bool_ty, table, zero64);
        let count = self.native_root32(ROOT_SAMPLER_POOL_COUNT_WORD);
        let in_range = spv_binary!(self.module, OpULessThan, self.bool_ty, tsc, count);
        let present = spv_binary!(
            self.module,
            OpLogicalAnd,
            self.bool_ty,
            table_present,
            in_range
        );
        let hit = self.module.id();
        let miss = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(present, hit, miss);
        self.module.label_id(hit);
        let ty = self.native.as_ref().unwrap().uint64;
        let wide = self.native_widen(tsc);
        let shift = self.native_u64(2);
        let byte = spv_shift!(self.module, OpShiftLeftLogical, ty, wide, shift);
        let at = self.native_add(table, byte);
        let word = self.native_metadata32(at);
        self.module.branch(done);
        self.module.label_id(miss);
        self.module.branch(done);
        self.module.label_id(done);
        spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(word), IdRef::from(hit)),
                (IdRef::from(self.zero), IdRef::from(miss)),
            ]
            .into_iter()
            .collect()
        )
    }

    fn native_direct_table_lookup(
        &mut self,
        group: cache::DirectGroup,
        handle: u32,
        policy: bool,
    ) -> ((u32, Option<u32>), u32) {
        // Sampler groups (12-bit handle 0..=4095) always use direct O(1) tables;
        // skipping mode dispatch & compact loops cuts ~50 insts per TEX site.
        if group.sampler {
            return self.native_direct_indexed_lookup(group, handle, policy);
        }
        let direct_blk = self.module.id();
        let compact_blk = self.module.id();
        let lookup_done = self.module.id();
        self.module.selection_merge(lookup_done);
        self.module
            .branch_cond(group.is_direct_mode, direct_blk, compact_blk);

        // MODE_DIRECT (0x0000_0000): O(1) direct table load (also handles empty table_len == 0).
        self.module.label_id(direct_blk);
        let ((d_elem, d_pol), d_exit) = self.native_direct_indexed_lookup(group, handle, policy);
        self.module.branch(lookup_done);

        // MODE_COMPACT (0x8000_0000): linear scan over `count = group.len & LEN_MASK` handles.
        self.module.label_id(compact_blk);
        let ((c_elem, c_pol), c_exit) =
            self.native_compact_binary_lookup(group, handle, policy, compact_blk);
        self.module.branch(lookup_done);

        self.module.label_id(lookup_done);
        let elem = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(d_elem), IdRef::from(d_exit)),
                (IdRef::from(c_elem), IdRef::from(c_exit)),
            ]
            .into_iter()
            .collect()
        );
        let pol = match (d_pol, c_pol) {
            (Some(dp), Some(cp)) => Some(spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(dp), IdRef::from(d_exit)),
                    (IdRef::from(cp), IdRef::from(c_exit)),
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
            let elem = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(pair));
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
        // Compact sparse tables hold only a handful of handles (typically 2-12);
        // a tight linear scan fits in one L0 cache line and cuts inlined ISA ~3.5x
        // vs a full binary search at every TEX site.
        let absent = self.uconst(u32::MAX);
        let count = group.compact_count;
        let ty = self.native.as_ref().unwrap().uint64;
        let shift = self.native_u64(if group.sampler { 3 } else { 2 });

        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let loop_done = self.module.id();
        let next_idx = self.module.id();
        let next_elem = self.module.id();
        let next_pol = policy.then(|| self.module.id());

        self.module.branch(head);
        self.module.label_id(head);
        let idx = spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(self.zero), IdRef::from(entry_label)),
                (IdRef::from(next_idx), IdRef::from(next)),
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
        let more = spv_binary!(self.module, OpULessThan, self.bool_ty, idx, count);
        self.module.loop_merge(loop_done, next);
        self.module.branch_cond(more, body, loop_done);

        self.module.label_id(body);
        let wide_idx = self.native_widen(idx);
        let byte_off = spv_shift!(self.module, OpShiftLeftLogical, ty, wide_idx, shift);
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
        let step_idx = spv_binary!(self.module, OpIAdd, self.uint_ty, idx, self.one);
        self.module.branch(next);

        self.module.label_id(next);
        self.module.emit(rspirv2::core::inst::OpSelect {
            id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
            id_result: rspirv2::operand::IdResult::from(next_idx),
            condition: IdRef::from(equal),
            object_1: IdRef::from(count),
            object_2: IdRef::from(step_idx),
        });
        self.module.emit(rspirv2::core::inst::OpSelect {
            id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
            id_result: rspirv2::operand::IdResult::from(next_elem),
            condition: IdRef::from(equal),
            object_1: IdRef::from(idx),
            object_2: IdRef::from(elem),
        });
        if let (Some(np), Some(lp), Some(cur_p)) = (next_pol, loaded_pol, pol) {
            self.module.emit(rspirv2::core::inst::OpSelect {
                id_result_type: rspirv2::operand::IdResultType::from(self.uint_ty),
                id_result: rspirv2::operand::IdResult::from(np),
                condition: IdRef::from(equal),
                object_1: IdRef::from(lp),
                object_2: IdRef::from(cur_p),
            });
        }
        self.module.branch(head);

        self.module.label_id(loop_done);
        ((elem, pol), loop_done)
    }
}
