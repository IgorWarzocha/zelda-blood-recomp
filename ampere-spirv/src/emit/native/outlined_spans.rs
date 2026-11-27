//! Share one admission search instead of cloning its CFG at every access.
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::{FunctionControl, StorageClass};
use rspirv2::operand::IdRef;

#[derive(Clone, Copy)]
pub(super) struct Lookup {
    function: u32,
    signature: u32,
    hinted: bool,
    cache_pointer: Option<u32>,
    pub(super) cache: Option<u32>,
}

impl Lookup {
    pub(super) fn function_variables(&mut self, module: &mut Module) {
        self.cache = self.cache_pointer.map(|pointer| module.fn_var(pointer));
    }
}

pub(super) fn declare(
    module: &mut Module,
    uint: u32,
    uint64: u32,
    cached: bool,
    hinted: bool,
) -> Lookup {
    let cache_pointer = cached.then(|| {
        let length = module.constant(uint, 9);
        let array = module.type_array(uint64, length);
        module.type_pointer(StorageClass::Function, array)
    });
    let mut params = vec![uint64, uint, uint64, uint, uint];
    params.extend(cache_pointer);
    if hinted {
        let boolean = module.type_bool();
        params.extend([boolean, uint64]);
    }
    Lookup {
        function: module.id(),
        signature: module.type_function_params(uint64, &params),
        hinted,
        cache_pointer,
        cache: None,
    }
}

impl Gen {
    pub(super) fn native_outlined_span(
        &mut self,
        guest: u32,
        bytes: u32,
        access: u32,
        hinted: bool,
    ) -> u32 {
        let n = self.native.as_ref().unwrap();
        let lookup = if hinted {
            n.hinted_spans
        } else {
            n.outlined_spans
        }
        .unwrap();
        let hint = hinted.then(|| (self.false_id, self.native_u64(0)));
        self.native_span_lookup_call(lookup, guest, bytes, access, hint)
    }

    pub(super) fn native_outlined_hint_span(
        &mut self,
        guest: u32,
        bytes: u32,
        access: u32,
        matched: u32,
        admitted: u32,
    ) -> Option<u32> {
        let lookup = self.native.as_ref().unwrap().hinted_spans?;
        Some(self.native_span_lookup_call(lookup, guest, bytes, access, Some((matched, admitted))))
    }

    fn native_span_lookup_call(
        &mut self,
        lookup: Lookup,
        guest: u32,
        bytes: u32,
        access: u32,
        hint: Option<(u32, u32)>,
    ) -> u32 {
        let ty = self.native.as_ref().unwrap().uint64;
        // Both root values were snapshotted at invocation entry. Passing them
        // does not read directory entries on the hinted success path.
        let directory = self.native_root64(ROOT_MEMORY_WORD);
        let count = self.native_root32(1);
        let bytes = self.uconst(bytes);
        let access = self.uconst(access);
        let mut args = vec![directory, count, guest, bytes, access];
        args.extend(lookup.cache);
        if let Some((matched, admitted)) = hint {
            args.extend([matched, admitted]);
        }
        self.module.call(ty, lookup.function, &args)
    }

    /// Called after main closes. Only parameters, helper-local variables and module
    /// constants/types may appear here; entry-root snapshot SSA does not dominate it.
    pub(in crate::emit) fn native_outlined_spans_emit(&mut self) {
        let Some(n) = self.native.as_ref() else {
            return;
        };
        let lookups = [n.outlined_spans, n.hinted_spans];
        for lookup in lookups.into_iter().flatten() {
            self.native_span_lookup_emit(lookup);
        }
    }

    fn native_span_lookup_emit(&mut self, lookup: Lookup) {
        let ty = self.native.as_ref().unwrap().uint64;
        let ptr64 = self.module.type_pointer(StorageClass::Function, ty);
        // Request sharing through the maintained optimizer. Driver inlining
        // remains a separate compilation decision.
        self.module.function_control(
            lookup.function,
            ty,
            lookup.signature,
            FunctionControl::DontInline,
        );
        let directory = self.module.parameter(ty);
        let count = self.module.parameter(self.uint_ty);
        let guest = self.module.parameter(ty);
        let bytes = self.module.parameter(self.uint_ty);
        let access = self.module.parameter(self.uint_ty);
        let cache = lookup
            .cache_pointer
            .map(|pointer| self.module.parameter(pointer));
        let hint = lookup.hinted.then(|| {
            (
                self.module.parameter(self.bool_ty),
                self.module.parameter(ty),
            )
        });
        self.module.label();
        let lo_var = self.module.fn_var(self.fn_uint);
        let hi_var = self.module.fn_var(self.fn_uint);
        let result_var = self.module.fn_var(ptr64);
        let hint_merge = hint.map(|(matched, admitted)| {
            // The match flag is independent of the physical-zero sentinel.
            // A matching hint always wins, even when its physical result faults.
            self.module.store(result_var, admitted);
            let search = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(matched, done, search);
            self.module.label_id(search);
            done
        });
        if let Some(cache) = cache {
            self.native_outlined_cache_probe(cache, guest, bytes, access);
        }
        let result = self.native_directory_search(
            directory,
            count,
            guest,
            bytes,
            access,
            [lo_var, hi_var, result_var],
            cache,
        );
        let result = if let Some(done) = hint_merge {
            self.module.store(result_var, result);
            self.module.branch(done);
            self.module.label_id(done);
            self.module.load(ty, result_var)
        } else {
            result
        };
        self.module.emit(OpReturnValue {
            value: IdRef::from(result),
        });
        self.module.function_end();
    }
}
