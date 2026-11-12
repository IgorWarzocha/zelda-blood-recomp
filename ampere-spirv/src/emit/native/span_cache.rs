//! Per-invocation translations over the command's immutable admitted directory.
use super::*;

pub(super) fn eligible(guest: &Guest) -> bool {
    if guest.stage != Stage::Compute {
        return false;
    }
    let lookups = guest
        .words
        .iter()
        .filter(|w| {
            matches!(
                w.opcode(),
                0x381 | 0x981 | 0xfae | 0x386 | 0x986 | 0x98e | 0x9a8 | 0x3a8 | 0x3a9
            )
        })
        .count();
    // Amortise cache state without duplicating its branches into huge unrolled
    // kernels, where the emitted-code and register costs outweigh lookup reuse.
    (48..=256).contains(&lookups)
}

#[derive(Clone, Copy, Default)]
struct Entry {
    base: u32,
    physical: u32,
    bytes: u32,
    access: u32,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Cache {
    entries: [Entry; 2],
    next: u32,
}

impl Cache {
    pub(super) fn function_variables(&mut self, module: &mut Module, p32: u32, p64: u32) {
        for entry in &mut self.entries {
            entry.base = module.fn_var(p64);
            entry.physical = module.fn_var(p64);
            entry.bytes = module.fn_var(p64);
            entry.access = module.fn_var(p32);
        }
        self.next = module.fn_var(p32);
    }
}

impl Gen {
    pub(super) fn native_span_cache_open(&mut self) {
        let Some(cache) = self.native.as_ref().and_then(|n| n.span_cache) else {
            return;
        };
        let zero64 = self.native_u64(0);
        for entry in cache.entries {
            for variable in [entry.base, entry.physical, entry.bytes] {
                self.module.store(variable, zero64);
            }
            self.module.store(entry.access, self.zero);
        }
        self.module.store(cache.next, self.zero);
    }

    pub(super) fn native_cached_span(&mut self, guest: u32, bytes: u32, access: u32) -> u32 {
        let native = self.native.as_ref().unwrap();
        let (cache, ty, result) = (native.span_cache.unwrap(), native.uint64, native.resolved);
        let zero = self.native_u64(0);
        let need = self.native_u64(u64::from(bytes));
        let requested = self.uconst(access);
        let mut resolved = zero;
        for entry in cache.entries {
            let base = self.module.load(ty, entry.base);
            let size = self.module.load(ty, entry.bytes);
            let physical = self.module.load(ty, entry.physical);
            let flags = self.module.load(self.uint_ty, entry.access);
            let delta = self.module.with_id(130, ty, &[guest, base]);
            let after = self.module.with_id(174, self.bool_ty, &[guest, base]);
            let inside = self.module.with_id(176, self.bool_ty, &[delta, size]);
            let inside = self.module.with_id(167, self.bool_ty, &[after, inside]);
            let remaining = self.module.with_id(130, ty, &[size, delta]);
            let enough = self.module.with_id(178, self.bool_ty, &[need, remaining]);
            let flags = self.module.with_id(199, self.uint_ty, &[flags, requested]);
            let permitted = self.module.with_id(170, self.bool_ty, &[flags, requested]);
            let range = self.module.with_id(167, self.bool_ty, &[inside, enough]);
            let valid = self.module.with_id(167, self.bool_ty, &[range, permitted]);
            let address = self.native_add(physical, delta);
            resolved = self.module.with_id(169, ty, &[valid, address, resolved]);
        }
        self.module.store(result, resolved);
        let missing = self.module.with_id(170, self.bool_ty, &[resolved, zero]);
        let search = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(missing, search, merge);
        self.module.label_id(search);
        self.native_search_span(guest, bytes, access);
        self.module.branch(merge);
        self.module.label_id(merge);
        self.module.load(ty, result)
    }

    pub(super) fn native_span_cache_fill(
        &mut self,
        base: u32,
        physical: u32,
        bytes: u32,
        access: u32,
    ) {
        let Some(cache) = self.native.as_ref().and_then(|n| n.span_cache) else {
            return;
        };
        let next = self.module.load(self.uint_ty, cache.next);
        for (index, entry) in cache.entries.into_iter().enumerate() {
            let index = self.uconst(index as u32);
            let selected = self.module.with_id(170, self.bool_ty, &[next, index]);
            let fill = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(selected, fill, done);
            self.module.label_id(fill);
            for (variable, value) in [
                (entry.base, base),
                (entry.physical, physical),
                (entry.bytes, bytes),
                (entry.access, access),
            ] {
                self.module.store(variable, value);
            }
            self.module.branch(done);
            self.module.label_id(done);
        }
        let next = self.module.with_id(198, self.uint_ty, &[next, self.one]);
        self.module.store(cache.next, next);
    }
}
