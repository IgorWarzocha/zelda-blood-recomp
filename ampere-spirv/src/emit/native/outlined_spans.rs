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

pub(super) fn declare(module: &mut Module, uint: u32, uint64: u32) -> Lookup {
    let length = module.constant(uint, 9);
    let array = module.type_array(uint64, length);
    let cache_pointer = module.type_pointer(7, array);
    Lookup {
        function: module.id(),
        signature: module
            .type_function_params(uint64, &[uint64, uint, uint64, uint, uint, cache_pointer]),
        cache_pointer,
        cache: 0,
    }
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
        self.native_outlined_cache_probe(cache, guest, bytes, access);
        let result = self.native_directory_search(
            directory,
            count,
            guest,
            bytes,
            access,
            [lo_var, hi_var, result_var],
            Some(cache),
        );
        self.module.code(254, &[result]);
        self.module.function_end();
    }
}
