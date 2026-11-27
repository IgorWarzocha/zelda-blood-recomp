//! Runtime-admitted address interval lookup and permission-checked resolution.
use super::*;

impl Gen {
    /// Search only runtime-admitted initialized intervals. A miss is observable
    /// and no physical access is made through the returned zero sentinel.
    pub(in crate::emit) fn native_resolve(
        &mut self,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
    ) -> u32 {
        self.native_find_span(guest, bytes, access, site, true)
    }

    pub(in crate::emit) fn native_find_span(
        &mut self,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
        fault: bool,
    ) -> u32 {
        let physical = self.native_hinted_span(guest, bytes, access, site);
        if fault {
            let zero = self.native_u64(0);
            let missing = spv_binary!(self.module, OpIEqual, self.bool_ty, physical, zero);
            let failed = self.module.id();
            let merge = self.module.id();
            self.module.selection_merge(merge);
            self.module.branch_cond(missing, failed, merge);
            self.module.label_id(failed);
            self.native_fault(guest, bytes, access, site);
            self.module.branch(merge);
            self.module.label_id(merge);
        }
        physical
    }

    pub(super) fn native_generic_span(&mut self, guest: u32, bytes: u32, access: u32) -> u32 {
        if self.native.as_ref().unwrap().outlined_spans.is_some() {
            self.native_outlined_span(guest, bytes, access, false)
        } else {
            self.native_search_span(guest, bytes, access)
        }
    }

    pub(super) fn native_hint_miss_span(&mut self, guest: u32, bytes: u32, access: u32) -> u32 {
        if self.native.as_ref().unwrap().hinted_spans.is_some() {
            self.native_outlined_span(guest, bytes, access, true)
        } else {
            self.native_search_span(guest, bytes, access)
        }
    }

    pub(super) fn native_search_span(&mut self, guest: u32, bytes: u32, access: u32) -> u32 {
        let n = self.native.as_ref().unwrap();
        let variables = [n.lo, n.hi, n.resolved];
        let count = self.native_root32(1);
        let directory = self.native_root64(ROOT_MEMORY_WORD);
        let bytes = self.uconst(bytes);
        let access = self.uconst(access);
        self.native_directory_search(directory, count, guest, bytes, access, variables, None)
    }

    /// Find the greatest interval base not exceeding the guest address. The
    /// directory ABI guarantees sorted, non-overlapping intervals, so only that
    /// candidate can contain the access. Search iterations read keys alone.
    pub(super) fn native_directory_search(
        &mut self,
        directory: u32,
        count: u32,
        guest: u32,
        bytes: u32,
        access: u32,
        [lo_var, hi_var, result_var]: [u32; 3],
        cache: Option<u32>,
    ) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        let zero64 = self.native_u64(0);
        self.module.store(lo_var, self.zero);
        self.module.store(hi_var, count);
        self.module.store(result_var, zero64);
        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let searched = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let lo = self.module.load(self.uint_ty, lo_var);
        let hi = self.module.load(self.uint_ty, hi_var);
        let more = spv_binary!(self.module, OpULessThan, self.bool_ty, lo, hi);
        self.module.loop_merge(searched, next);
        self.module.branch_cond(more, body, searched);
        self.module.label_id(body);
        let distance = spv_binary!(self.module, OpISub, self.uint_ty, hi, lo);
        let half = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            distance,
            self.one
        );
        let mid = spv_binary!(self.module, OpIAdd, self.uint_ty, lo, half);
        let span = self.native_directory_entry(directory, mid);
        let base = self.native_metadata64(span);
        let before = spv_binary!(self.module, OpULessThan, self.bool_ty, guest, base);
        let after_mid = spv_binary!(self.module, OpIAdd, self.uint_ty, mid, self.one);
        let lo = self.module.select(self.uint_ty, before, lo, after_mid);
        let hi = self.module.select(self.uint_ty, before, mid, hi);
        self.module.store(lo_var, lo);
        self.module.store(hi_var, hi);
        self.module.branch(next);
        self.module.label_id(next);
        self.module.branch(head);
        self.module.label_id(searched);
        let end = self.module.load(self.uint_ty, lo_var);
        let has_predecessor = spv_binary!(self.module, OpINotEqual, self.bool_ty, end, self.zero);
        let candidate = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(has_predecessor, candidate, done);
        self.module.label_id(candidate);
        let index = spv_binary!(self.module, OpISub, self.uint_ty, end, self.one);
        let span = self.native_directory_entry(directory, index);
        let base = self.native_metadata64(span);
        let sixteen = self.native_u64(16);
        let size_address = self.native_add(span, sixteen);
        let size = self.native_metadata64(size_address);
        let delta = spv_binary!(self.module, OpISub, ty, guest, base);
        let inside = spv_binary!(self.module, OpULessThan, self.bool_ty, delta, size);
        let need = self.native_widen(bytes);
        let remaining = spv_binary!(self.module, OpISub, ty, size, delta);
        let enough = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, need, remaining);
        let permission_offset = self.native_u64(24);
        let permission_address = self.native_add(span, permission_offset);
        let flags = self.native_metadata32(permission_address);
        let permission = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, flags, access);
        let permitted = spv_binary!(self.module, OpIEqual, self.bool_ty, permission, access);
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, inside, enough);
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, valid, permitted);
        let eight = self.native_u64(8);
        let physical_address = self.native_add(span, eight);
        let physical = self.native_metadata64(physical_address);
        if let Some(cache) = cache {
            // The cache admits no access itself. Every probe rechecks complete
            // extent and permission, including after a gap or permission miss.
            self.native_outlined_cache_fill(cache, base, physical, size, flags);
        }
        let physical = self.native_add(physical, delta);
        let physical = self.module.select(ty, valid, physical, zero64);
        self.module.store(result_var, physical);
        self.module.branch(done);
        self.module.label_id(done);
        self.module.load(ty, result_var)
    }

    fn native_directory_entry(&mut self, directory: u32, index: u32) -> u32 {
        let index = self.native_widen(index);
        let stride = self.native_u64((MEMORY_SPAN_WORDS * 4) as u64);
        let ty = self.native.as_ref().unwrap().uint64;
        let offset = spv_binary!(self.module, OpIMul, ty, index, stride);
        self.native_add(directory, offset)
    }
}
