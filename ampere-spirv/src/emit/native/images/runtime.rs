//! O(1) direct-indexed runtime descriptor lookup using global descriptor heaps and ImageMapSlice v4 headers.
use super::*;
use crate::interface::{
    ROOT_IMAGE_POOL_COUNT_WORD, ROOT_IMAGE_POOL_WORD, ROOT_SAMPLER_POOL_COUNT_WORD,
    ROOT_SAMPLER_POOL_WORD, ROOT_TIC_META_WORD,
};
use rspirv2::operand::IdRef;

impl Gen {
    /// Resolve descriptor element index in pure SSA from the global heap or
    /// entry-hoisted exact `DirectGroup` table.
    pub(super) fn native_runtime_image_lookup(
        &mut self,
        binding: u32,
        header: lookup::Header,
        handle: u32,
    ) -> u32 {
        let block = self.module.current_block();
        {
            let native = self.native.as_mut().unwrap();
            if native.image_lookup_block != block {
                native.image_lookup_block = block;
                native.image_lookup_cache.clear();
            } else if let Some(&(_, _, elem)) = native
                .image_lookup_cache
                .iter()
                .find(|&&(b, h, _)| b == binding && h == handle)
            {
                return elem;
            }
        }
        let result = if matches!(header.count, lookup::Count::Runtime { .. }) {
            self.native_direct_index(header.sampler, binding, handle)
        } else {
            let group = self
                .native
                .as_ref()
                .unwrap()
                .image_cache
                .direct
                .as_ref()
                .expect("runtime directory opened at shader entry")
                .groups[&binding];
            self.native_direct_indexed_lookup(group, handle)
        };
        // Record under the post-lookup merge block so subsequent lookups in the
        // same straight-line block (e.g., TXQ + TEX or multi-tap PCF) reuse it.
        let exit_block = self.module.current_block();
        let native = self.native.as_mut().unwrap();
        native.image_lookup_block = exit_block;
        native.image_lookup_cache.push((binding, handle, result));
        result
    }

    /// Guest id plus the pool slice. An id outside the bound pool is `u32::MAX`,
    /// so the caller's `OpULessThan` rejects it instead of reading the next slice.
    /// Sampled candidates also require `tic_meta[tic]` valid and the binding's scalar.
    fn native_direct_index(&mut self, sampler: bool, binding: u32, handle: u32) -> u32 {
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
        if sampler {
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
            let hit_block = self.module.current_block();
            self.module.branch(done);
            self.module.label_id(miss);
            self.module.branch(done);
            self.module.label_id(done);
            return spv_result!(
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
        if !storage && let (Some(component), Some(shape)) = (component, shape) {
            element = self.native_tic_meta_match(handle, component, shape, element, absent);
        }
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
                (IdRef::from(element), IdRef::from(hit_block)),
                (IdRef::from(absent), IdRef::from(miss)),
            ]
            .into_iter()
            .collect()
        )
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

    fn native_direct_indexed_lookup(&mut self, group: cache::DirectGroup, handle: u32) -> u32 {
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
        let loaded_elem = self.native_metadata32(at);
        self.module.branch(fast_done);

        self.module.label_id(fast_miss);
        self.module.branch(fast_done);

        self.module.label_id(fast_done);
        spv_result!(
            self.module,
            OpPhi,
            self.uint_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(loaded_elem), IdRef::from(fast_load)),
                (IdRef::from(absent), IdRef::from(fast_miss)),
            ]
            .into_iter()
            .collect()
        )
    }
}
