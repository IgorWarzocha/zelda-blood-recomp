//! Queue-proven translation metadata, never snapshots of guest pointer contents.
use super::*;

#[derive(Clone, Copy)]
struct Entry {
    base: u32,
    physical: u32,
    bytes: u32,
    access: u32,
}

#[derive(Default)]
pub(in crate::emit) struct Hints {
    sites: BTreeMap<u32, usize>,
    slots: usize,
    entries: Vec<Entry>,
}

impl Hints {
    pub(in crate::emit) fn plan(analysis: &Analysis) -> Self {
        let keys = analysis.global_hint_keys();
        let mut sites = BTreeMap::new();
        for (instruction, key) in analysis.global_hint_candidates() {
            let slot = keys.binary_search(&key).unwrap();
            // One candidate suffices: a mismatch retains the authoritative search.
            sites.entry(instruction).or_insert(slot);
        }
        Self {
            sites,
            slots: keys.len(),
            entries: Vec::new(),
        }
    }
}

impl Gen {
    pub(super) fn native_root_hints_open(&mut self) {
        let slots = self.native.as_ref().unwrap().root_hints.slots;
        self.native.as_mut().unwrap().root_hints.entries.clear();
        if slots == 0 {
            return;
        }
        let directory = self.native_root64(ROOT_HINTS_WORD);
        let count = self.native_root32(ROOT_HINT_COUNT_WORD);
        let ty = self.native.as_ref().unwrap().uint64;
        let zero = self.native_u64(0);
        let present = self.module.with_id(171, self.bool_ty, &[directory, zero]);
        for slot in 0..slots {
            let index = self.uconst(slot as u32);
            let in_bounds = self.module.with_id(176, self.bool_ty, &[index, count]);
            let valid = self
                .module
                .with_id(167, self.bool_ty, &[present, in_bounds]);
            let absent = self.module.id();
            let load = self.module.id();
            let merge = self.module.id();
            // Explicit predecessor labels keep the phi independent of earlier CFG.
            self.module.branch(absent);
            self.module.label_id(absent);
            self.module.selection_merge(merge);
            self.module.branch_cond(valid, load, merge);
            self.module.label_id(load);
            let offset = self.native_u64((slot * MEMORY_SPAN_WORDS * 4) as u64);
            let address = self.native_add(directory, offset);
            let base = self.native_metadata64(address);
            let eight = self.native_u64(8);
            let at = self.native_add(address, eight);
            let physical = self.native_metadata64(at);
            let sixteen = self.native_u64(16);
            let at = self.native_add(address, sixteen);
            let bytes = self.native_metadata64(at);
            let twenty_four = self.native_u64(24);
            let at = self.native_add(address, twenty_four);
            let access = self.native_metadata32(at);
            self.module.branch(merge);
            self.module.label_id(merge);
            let base = self.module.with_id(245, ty, &[zero, absent, base, load]);
            let physical = self
                .module
                .with_id(245, ty, &[zero, absent, physical, load]);
            let bytes = self.module.with_id(245, ty, &[zero, absent, bytes, load]);
            let access = self
                .module
                .with_id(245, self.uint_ty, &[self.zero, absent, access, load]);
            self.native
                .as_mut()
                .unwrap()
                .root_hints
                .entries
                .push(Entry {
                    base,
                    physical,
                    bytes,
                    access,
                });
        }
    }

    pub(super) fn native_hinted_span(
        &mut self,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
    ) -> u32 {
        let hints = &self.native.as_ref().unwrap().root_hints;
        let Some(&slot) = hints.sites.get(&site) else {
            return self.native_generic_span(guest, bytes, access);
        };
        let entry = hints.entries[slot];
        let ty = self.native.as_ref().unwrap().uint64;
        let delta = self.module.with_id(130, ty, &[guest, entry.base]);
        let after = self.module.with_id(174, self.bool_ty, &[guest, entry.base]);
        let inside = self
            .module
            .with_id(176, self.bool_ty, &[delta, entry.bytes]);
        let range = self.module.with_id(167, self.bool_ty, &[after, inside]);
        let remaining = self.module.with_id(130, ty, &[entry.bytes, delta]);
        let need = self.native_u64(u64::from(bytes));
        let enough = self.module.with_id(178, self.bool_ty, &[need, remaining]);
        let requested = self.uconst(access);
        let flags = self
            .module
            .with_id(199, self.uint_ty, &[entry.access, requested]);
        let permitted = self.module.with_id(170, self.bool_ty, &[flags, requested]);
        let range = self.module.with_id(167, self.bool_ty, &[range, enough]);
        let valid = self.module.with_id(167, self.bool_ty, &[range, permitted]);
        let hit = self.module.id();
        let miss = self.module.id();
        let searched = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, hit, miss);
        self.module.label_id(hit);
        let physical = self.native_add(entry.physical, delta);
        self.module.branch(done);
        self.module.label_id(miss);
        let fallback = self.native_generic_span(guest, bytes, access);
        self.module.branch(searched);
        self.module.label_id(searched);
        self.module.branch(done);
        self.module.label_id(done);
        self.module
            .with_id(245, ty, &[physical, hit, fallback, searched])
    }
}
