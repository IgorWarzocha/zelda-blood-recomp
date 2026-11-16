//! Deduplicate local bank operands without a per-word scalar interpreter.
use super::*;
use crate::native::asynchronous::NativeRootSelection;

pub(super) struct Pointers {
    entries: Vec<((u8, u32), u64)>,
}

impl Pointers {
    pub(super) fn collect(
        roots: Option<&NativeRootSelection>,
        info: n::ProgramInfo,
        unresolved: u32,
    ) -> Result<Self, Fallback> {
        for root in roots.into_iter().flat_map(|roots| roots.iter()) {
            if root.deferred.is_some() {
                return Err(Fallback::Deferred);
            }
            if root.receipt.is_some() {
                return Err(Fallback::Diagnostic);
            }
            let Some(proof) = &root.proof else { continue };
            let origin = &proof.origin;
            if origin.path.depth != 0 {
                return Err(Fallback::Nested);
            }
            if !local::owned(info, origin.bank) {
                return Err(Fallback::QueuedBank);
            }
            // An unresolved access class never performs an extent evaluation.
            // Unknown extents remain unbounded; only a needed scalar expression
            // requires the general evaluator. No displacement is approximated.
            if proof.leaf
                && root.declared
                && root.access & !unresolved != 0
                && origin.extent.bytes != 0
                && origin
                    .extent
                    .displacement
                    .as_ref()
                    .is_some_and(|offset| !offset.terms.is_empty())
            {
                return Err(Fallback::ScalarBounds);
            }
        }
        let mut entries = Vec::with_capacity(roots.map_or(0, |roots| roots.len()));
        for proof in roots
            .into_iter()
            .flat_map(|roots| roots.iter())
            .filter_map(|root| root.proof.as_ref())
        {
            entries.push(((proof.origin.bank, proof.origin.byte), 0));
        }
        entries.sort_unstable_by_key(|entry| entry.0);
        entries.dedup_by_key(|entry| entry.0);
        Ok(Self { entries })
    }

    pub(super) fn resolve(
        &mut self,
        executor: &Executor,
        source: &n::Source,
        info: n::ProgramInfo,
        banks: &mut Banks,
        groups: Option<[u32; 3]>,
    ) -> Result<(), Fallback> {
        for entry in &mut self.entries {
            let (bank, byte) = entry.0;
            // These are CPU-owned stage bytes, never queued guest memory.
            // An unavailable/error operand returns to the original ordered
            // path, preserving its discovery, failure and read ordering.
            let Some(pointer) = local::pointer(executor, source, info, banks, groups, bank, byte)
                .ok()
                .flatten()
            else {
                return Err(Fallback::Unavailable);
            };
            entry.1 = pointer;
        }
        Ok(())
    }

    pub(super) fn get(&self, origin: &n::GlobalRoot) -> u64 {
        let key = (origin.bank, origin.byte);
        let at = self
            .entries
            .binary_search_by_key(&key, |entry| entry.0)
            .unwrap();
        self.entries[at].1
    }
}
