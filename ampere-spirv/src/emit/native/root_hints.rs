//! Queue-proven translation metadata, never snapshots of guest pointer contents.
use super::*;
use rspirv2::operand::IdRef;

#[derive(Clone, Copy)]
struct Entry {
    lower: u32,
    upper: u32,
    bias: u32,
}

#[derive(Clone, Copy)]
struct Span {
    base: u32,
    bytes: u32,
    access: u32,
}

#[derive(Default)]
pub(in crate::emit) struct Hints {
    sites: BTreeMap<u32, Vec<usize>>,
    requests: Vec<BTreeSet<(u32, u32)>>,
    entries: BTreeMap<(usize, u32, u32), Entry>,
}

impl Hints {
    /// Source shape only: execution must still check the original hint domain.
    pub(super) fn planned(&self, site: u32, bytes: u32, access: u32) -> bool {
        self.sites
            .get(&site)
            .into_iter()
            .flatten()
            .any(|&slot| self.requests[slot].contains(&(bytes, access)))
    }

    pub(in crate::emit) fn plan(analysis: &Analysis) -> Self {
        let keys = analysis.global_hint_keys();
        let mut sites = BTreeMap::<u32, Vec<usize>>::new();
        for (instruction, key) in analysis.global_hint_candidates() {
            let slot = keys.binary_search(&key).unwrap();
            let slots = sites.entry(instruction).or_default();
            // Preserve the prior first candidate and bound live qualification
            // state at ambiguous joins. Further alternatives use the directory.
            if slots.len() < 4 && !slots.contains(&slot) {
                slots.push(slot);
            }
        }
        let mut requests = vec![BTreeSet::new(); keys.len()];
        for (site, bytes, access) in analysis
            .global_roots
            .iter()
            .map(|root| (root.instruction, root.extent.bytes, root.access))
            .chain(
                analysis
                    .indexed_global_roots
                    .iter()
                    .map(|root| (root.instruction, root.extent.bytes, root.access)),
            )
        {
            if bytes == 0 {
                continue;
            }
            for &slot in &sites[&site] {
                requests[slot].insert((bytes, access));
                if bytes > 4 && (access == ACCESS_READ || access == ACCESS_WRITE) {
                    // A vector's cold arm retains independent four-byte reads.
                    requests[slot].insert((4, access));
                }
            }
        }
        Self {
            sites,
            requests,
            entries: BTreeMap::new(),
        }
    }
}

impl Gen {
    pub(super) fn native_root_hints_open(&mut self) {
        let requests = self.native.as_ref().unwrap().root_hints.requests.clone();
        self.native.as_mut().unwrap().root_hints.entries.clear();
        if requests.is_empty() {
            return;
        }
        let directory = self.native_root64(ROOT_HINTS_WORD);
        let count = self.native_root32(ROOT_HINT_COUNT_WORD);
        let ty = self.native.as_ref().unwrap().uint64;
        let zero = self.native_u64(0);
        let present = spv_binary!(self.module, OpINotEqual, self.bool_ty, directory, zero);
        for (slot, requests) in requests.into_iter().enumerate() {
            if requests.is_empty() {
                continue;
            }
            let index = self.uconst(slot as u32);
            let in_bounds = spv_binary!(self.module, OpULessThan, self.bool_ty, index, count);
            let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, present, in_bounds);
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
            let base = spv_result!(self.module, OpPhi, ty, pair_id_ref_id_ref: [(IdRef::from(zero), IdRef::from(absent)), (IdRef::from(base), IdRef::from(load))].into_iter().collect());
            let physical = spv_result!(self.module, OpPhi, ty, pair_id_ref_id_ref: [(IdRef::from(zero), IdRef::from(absent)), (IdRef::from(physical), IdRef::from(load))].into_iter().collect());
            let bytes = spv_result!(self.module, OpPhi, ty, pair_id_ref_id_ref: [(IdRef::from(zero), IdRef::from(absent)), (IdRef::from(bytes), IdRef::from(load))].into_iter().collect());
            let access = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(self.zero), IdRef::from(absent)), (IdRef::from(access), IdRef::from(load))].into_iter().collect());
            let span = Span {
                base,
                bytes,
                access,
            };
            let bias = spv_binary!(self.module, OpISub, ty, physical, base);
            for (bytes, access) in requests {
                let entry = self.native_prepare_hint(span, bias, bytes, access);
                self.native
                    .as_mut()
                    .unwrap()
                    .root_hints
                    .entries
                    .insert((slot, bytes, access), entry);
            }
        }
    }

    fn native_prepare_hint(&mut self, span: Span, bias: u32, bytes: u32, access: u32) -> Entry {
        let ty = self.native.as_ref().unwrap().uint64;
        let need = self.native_u64(u64::from(bytes));
        let enough = spv_binary!(
            self.module,
            OpUGreaterThanEqual,
            self.bool_ty,
            span.bytes,
            need
        );
        let requested = self.uconst(access);
        let flags = spv_binary!(
            self.module,
            OpBitwiseAnd,
            self.uint_ty,
            span.access,
            requested
        );
        let permitted = spv_binary!(self.module, OpIEqual, self.bool_ty, flags, requested);
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, enough, permitted);
        let limit = spv_binary!(self.module, OpISub, ty, span.bytes, need);
        let upper = self.native_add(span.base, limit);
        let overflow = spv_binary!(self.module, OpULessThan, self.bool_ty, upper, span.base);
        let maximum = self.native_u64(u64::MAX);
        // Preserve the original non-wrapping guest >= base domain even if
        // the metadata extent itself extends beyond the address space.
        let upper = self.module.select(ty, overflow, maximum, upper);
        let lower = self.module.select(ty, valid, span.base, maximum);
        let zero = self.native_u64(0);
        let upper = self.module.select(ty, valid, upper, zero);
        // An empty or unpermitted hint is the impossible interval [MAX, 0].
        Entry { lower, upper, bias }
    }

    pub(super) fn native_hinted_span(
        &mut self,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
    ) -> u32 {
        let hints = &self.native.as_ref().unwrap().root_hints;
        let entries: Vec<_> = hints
            .sites
            .get(&site)
            .into_iter()
            .flatten()
            .filter_map(|&slot| hints.entries.get(&(slot, bytes, access)).copied())
            .collect();
        if entries.is_empty() {
            return self.native_generic_span(guest, bytes, access);
        }
        let ty = self.native.as_ref().unwrap().uint64;
        let mut matched = self.false_id;
        let mut physical = self.native_u64(0);
        // Only pure interval tests and address arithmetic move before the branch.
        // Reverse selection preserves the original first matching hint, including
        // a matched physical-zero sentinel. No guest bytes are read here.
        for entry in entries.into_iter().rev() {
            let after = spv_binary!(
                self.module,
                OpUGreaterThanEqual,
                self.bool_ty,
                guest,
                entry.lower
            );
            let before = spv_binary!(
                self.module,
                OpULessThanEqual,
                self.bool_ty,
                guest,
                entry.upper
            );
            let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, after, before);
            let admitted = self.native_add(guest, entry.bias);
            physical = self.module.select(ty, valid, admitted, physical);
            matched = spv_binary!(self.module, OpLogicalOr, self.bool_ty, matched, valid);
        }
        if let Some(result) =
            self.native_outlined_hint_span(guest, bytes, access, matched, physical)
        {
            return result;
        }
        // Small source classes keep their existing inline directory policy.
        // This function-local result scratch already belongs to the complete
        // directory lookup. Every path overwrites it before the final load.
        let result = self.native.as_ref().unwrap().resolved;
        self.module.store(result, physical);
        let miss = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(matched, merge, miss);
        self.module.label_id(miss);
        let physical = self.native_hint_miss_span(guest, bytes, access);
        self.module.store(result, physical);
        self.module.branch(merge);
        self.module.label_id(merge);
        self.module.load(ty, result)
    }
}
