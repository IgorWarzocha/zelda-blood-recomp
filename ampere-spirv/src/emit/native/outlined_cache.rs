//! Invocation-local admission metadata shared by the outlined lookup calls.
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::StorageClass;
use rspirv2::operand::IdRef;

impl Gen {
    pub(super) fn native_outlined_cache_open(&mut self) {
        let Some(cache) = self.native.as_ref().and_then(|n| n.outlined_spans?.cache) else {
            return;
        };
        let zero = self.native_u64(0);
        for index in 0..9 {
            let pointer = self.outlined_cache_word(cache, index);
            self.module.store(pointer, zero);
        }
    }

    fn outlined_cache_word(&mut self, cache: u32, index: u32) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        let pointer = self.module.type_pointer(StorageClass::Function, ty);
        let index = self.uconst(index);
        self.module.access_chain(pointer, cache, &[index])
    }

    fn outlined_cache_load(&mut self, cache: u32, index: u32) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        let pointer = self.outlined_cache_word(cache, index);
        self.module.load(ty, pointer)
    }

    pub(super) fn native_outlined_cache_probe(
        &mut self,
        cache: u32,
        guest: u32,
        bytes: u32,
        access: u32,
    ) {
        let ty = self.native.as_ref().unwrap().uint64;
        let need = self.native_widen(bytes);
        let requested = self.native_widen(access);
        for entry in 0..2 {
            let base = self.outlined_cache_load(cache, entry * 4);
            let physical = self.outlined_cache_load(cache, entry * 4 + 1);
            let size = self.outlined_cache_load(cache, entry * 4 + 2);
            let flags = self.outlined_cache_load(cache, entry * 4 + 3);
            let delta = spv_binary!(self.module, OpISub, ty, guest, base);
            let after = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, guest, base);
            let inside = spv_binary!(self.module, OpULessThan, self.bool_ty, delta, size);
            let inside = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, after, inside);
            let remaining = spv_binary!(self.module, OpISub, ty, size, delta);
            let enough = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, need, remaining);
            let permission = spv_binary!(self.module, OpBitwiseAnd, ty, flags, requested);
            let permitted = spv_binary!(self.module, OpIEqual, self.bool_ty, permission, requested);
            let range = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, inside, enough);
            let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, range, permitted);
            let hit = self.module.id();
            let miss = self.module.id();
            self.module.selection_merge(miss);
            self.module.branch_cond(valid, hit, miss);
            self.module.label_id(hit);
            let address = self.native_add(physical, delta);
            self.module.emit(OpReturnValue {
                value: IdRef::from(address),
            });
            self.module.label_id(miss);
        }
    }

    pub(super) fn native_outlined_cache_fill(
        &mut self,
        cache: u32,
        base: u32,
        physical: u32,
        size: u32,
        flags: u32,
    ) {
        let ty = self.native.as_ref().unwrap().uint64;
        let flags = self.native_widen(flags);
        let next = self.outlined_cache_load(cache, 8);
        for entry in 0..2 {
            let index = self.native_u64(u64::from(entry));
            let selected = spv_binary!(self.module, OpIEqual, self.bool_ty, next, index);
            let fill = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(selected, fill, done);
            self.module.label_id(fill);
            for (field, value) in [base, physical, size, flags].into_iter().enumerate() {
                let pointer = self.outlined_cache_word(cache, entry * 4 + field as u32);
                self.module.store(pointer, value);
            }
            self.module.branch(done);
            self.module.label_id(done);
        }
        let one = self.native_u64(1);
        let next = spv_binary!(self.module, OpBitwiseXor, ty, next, one);
        let pointer = self.outlined_cache_word(cache, 8);
        self.module.store(pointer, next);
    }
}
