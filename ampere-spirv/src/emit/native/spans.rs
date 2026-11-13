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
            let missing = self.module.with_id(170, self.bool_ty, &[physical, zero]);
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
            self.native_outlined_span(guest, bytes, access)
        } else if self.native.as_ref().unwrap().span_cache.is_some() {
            self.native_cached_span(guest, bytes, access)
        } else {
            self.native_search_span(guest, bytes, access)
        }
    }

    pub(super) fn native_search_span(&mut self, guest: u32, bytes: u32, access: u32) -> u32 {
        let n = self.native.as_ref().unwrap();
        let (lo_var, hi_var, result_var, ty) = (n.lo, n.hi, n.resolved, n.uint64);
        let count = self.native_root32(1);
        let directory = self.native_root64(ROOT_MEMORY_WORD);
        let zero64 = self.native_u64(0);
        self.store(lo_var, self.zero);
        self.store(hi_var, count);
        self.store(result_var, zero64);
        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let lo = self.load(self.fn_uint, lo_var);
        let hi = self.load(self.fn_uint, hi_var);
        let more = self.module.with_id(176, self.bool_ty, &[lo, hi]);
        self.module.loop_merge(done, next);
        self.module.branch_cond(more, body, done);
        self.module.label_id(body);
        let sum = self.module.with_id(128, self.uint_ty, &[lo, hi]);
        let mid = self.module.with_id(194, self.uint_ty, &[sum, self.one]);
        let stride = self.uconst((MEMORY_SPAN_WORDS * 4) as u32);
        let offset = self.module.with_id(132, self.uint_ty, &[mid, stride]);
        let offset = self.native_widen(offset);
        let span = self.native_add(directory, offset);
        let base = self.native_read64(span);
        let before = self.module.with_id(176, self.bool_ty, &[guest, base]);
        let lower = self.module.id();
        let upper = self.module.id();
        let searched = self.module.id();
        self.module.selection_merge(searched);
        self.module.branch_cond(before, lower, upper);
        self.module.label_id(lower);
        self.store(hi_var, mid);
        self.module.branch(searched);
        self.module.label_id(upper);
        let sixteen = self.native_u64(16);
        let size_address = self.native_add(span, sixteen);
        let size = self.native_read64(size_address);
        let delta = self.module.with_id(130, ty, &[guest, base]);
        let inside = self.module.with_id(176, self.bool_ty, &[delta, size]);
        let found = self.module.id();
        let beyond = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(inside, found, beyond);
        self.module.label_id(beyond);
        let after_mid = self.module.with_id(128, self.uint_ty, &[mid, self.one]);
        self.store(lo_var, after_mid);
        self.module.branch(checked);
        self.module.label_id(found);
        let need = self.native_u64(u64::from(bytes));
        let remaining = self.module.with_id(130, ty, &[size, delta]);
        let enough = self.module.with_id(178, self.bool_ty, &[need, remaining]);
        let permission_offset = self.native_u64(24);
        let permission_address = self.native_add(span, permission_offset);
        let flags = self.native_read32(permission_address);
        let requested = self.uconst(access);
        let permission = self.module.with_id(199, self.uint_ty, &[flags, requested]);
        let permitted = self
            .module
            .with_id(170, self.bool_ty, &[permission, requested]);
        let valid = self.module.with_id(167, self.bool_ty, &[enough, permitted]);
        let eight = self.native_u64(8);
        let physical_address = self.native_add(span, eight);
        let physical = self.native_read64(physical_address);
        self.native_span_cache_fill(base, physical, size, flags);
        let physical = self.native_add(physical, delta);
        let physical = self.module.with_id(169, ty, &[valid, physical, zero64]);
        self.store(result_var, physical);
        self.store(hi_var, lo); // Terminate even when this admitted interval lacks permission.
        self.module.branch(checked);
        self.module.label_id(checked);
        self.module.branch(searched);
        self.module.label_id(searched);
        self.module.branch(next);
        self.module.label_id(next);
        self.module.branch(head);
        self.module.label_id(done);
        self.module.load(ty, result_var)
    }
}
