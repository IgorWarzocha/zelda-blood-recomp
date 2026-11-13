//! Large kernels share one admission search instead of cloning its CFG at every access.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Lookup {
    function: u32,
    signature: u32,
    pub(super) cache_pointer: u32,
    pub(super) cache: u32,
}

impl Lookup {
    pub(super) fn function_variables(&mut self, module: &mut Module) {
        self.cache = module.fn_var(self.cache_pointer);
    }
}

pub(super) fn declare(
    module: &mut Module,
    guest: &Guest,
    uint: u32,
    uint64: u32,
) -> Option<Lookup> {
    let accesses = guest
        .words
        .iter()
        .filter(|word| {
            matches!(
                word.opcode(),
                0x381 | 0x981 | 0xfae | 0x386 | 0x986 | 0x98e | 0x9a8 | 0x3a8 | 0x3a9
            )
        })
        .count();
    if guest.stage != Stage::Compute || accesses <= 256 {
        return None;
    }
    let length = module.constant(uint, 9);
    let array = module.type_array(uint64, length);
    let cache_pointer = module.type_pointer(7, array);
    Some(Lookup {
        function: module.id(),
        signature: module
            .type_function_params(uint64, &[uint64, uint, uint64, uint, uint, cache_pointer]),
        cache_pointer,
        cache: 0,
    })
}

impl Gen {
    pub(super) fn native_outlined_span(&mut self, guest: u32, bytes: u32, access: u32) -> u32 {
        let n = self.native.as_ref().unwrap();
        let (lookup, ty) = (n.outlined_spans.unwrap(), n.uint64);
        let directory = self.native_root64(ROOT_MEMORY_WORD);
        let count = self.native_root32(1);
        let bytes = self.uconst(bytes);
        let access = self.uconst(access);
        self.module.with_id(
            57,
            ty,
            &[
                lookup.function,
                directory,
                count,
                guest,
                bytes,
                access,
                lookup.cache,
            ],
        )
    }

    /// Called after main closes. Only parameters, helper-local variables and module
    /// constants/types may appear here; entry-root snapshot SSA does not dominate it.
    pub(in crate::emit) fn native_outlined_spans_emit(&mut self) {
        let Some(n) = self.native.as_ref() else {
            return;
        };
        let Some(lookup) = n.outlined_spans else {
            return;
        };
        let ty = n.uint64;
        let ptr64 = self.module.type_pointer(7, ty);
        // DontInline is consumed by SPIRV-Tools' exhaustive entry-point inliner.
        self.module
            .function_control(lookup.function, ty, lookup.signature, 2);
        let directory = self.module.with_id(55, ty, &[]);
        let count = self.module.with_id(55, self.uint_ty, &[]);
        let guest = self.module.with_id(55, ty, &[]);
        let bytes = self.module.with_id(55, self.uint_ty, &[]);
        let access = self.module.with_id(55, self.uint_ty, &[]);
        let cache = self.module.with_id(55, lookup.cache_pointer, &[]);
        self.module.label();
        let lo_var = self.module.fn_var(self.fn_uint);
        let hi_var = self.module.fn_var(self.fn_uint);
        let result_var = self.module.fn_var(ptr64);
        let zero = self.native_u64(0);
        self.native_outlined_cache_probe(cache, guest, bytes, access);
        self.module.store(lo_var, self.zero);
        self.module.store(hi_var, count);
        self.module.store(result_var, zero);
        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let lo = self.module.load(self.uint_ty, lo_var);
        let hi = self.module.load(self.uint_ty, hi_var);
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
        self.module.store(hi_var, mid);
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
        self.module.store(lo_var, after_mid);
        self.module.branch(checked);
        self.module.label_id(found);
        let need = self.native_widen(bytes);
        let remaining = self.module.with_id(130, ty, &[size, delta]);
        let enough = self.module.with_id(178, self.bool_ty, &[need, remaining]);
        let permission_offset = self.native_u64(24);
        let permission_address = self.native_add(span, permission_offset);
        let flags = self.native_read32(permission_address);
        let permission = self.module.with_id(199, self.uint_ty, &[flags, access]);
        let permitted = self
            .module
            .with_id(170, self.bool_ty, &[permission, access]);
        let valid = self.module.with_id(167, self.bool_ty, &[enough, permitted]);
        let eight = self.native_u64(8);
        let physical_address = self.native_add(span, eight);
        let physical = self.native_read64(physical_address);
        self.native_outlined_cache_fill(cache, base, physical, size, flags);
        let physical = self.native_add(physical, delta);
        let physical = self.module.with_id(169, ty, &[valid, physical, zero]);
        self.module.store(result_var, physical);
        // The containing interval is authoritative even on a width/permission miss.
        self.module.store(hi_var, lo);
        self.module.branch(checked);
        self.module.label_id(checked);
        self.module.branch(searched);
        self.module.label_id(searched);
        self.module.branch(next);
        self.module.label_id(next);
        self.module.branch(head);
        self.module.label_id(done);
        let result = self.module.load(ty, result_var);
        self.module.code(254, &[result]);
        self.module.function_end();
    }
}
