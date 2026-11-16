//! Fixed-displacement source consumers with fresh CPU-owned bank parameters.
use super::plan::{Facts, Plan};
use super::*;
use crate::native::asynchronous::{NativeRootSnapshot, StorageFailures};
mod diagnostics;
mod pointers;
pub(super) use diagnostics::record;

#[derive(Clone, Copy)]
#[repr(usize)]
pub(super) enum Fallback {
    Deferred,
    Diagnostic,
    Nested,
    QueuedBank,
    ScalarBounds,
    Unavailable,
}

impl Executor {
    pub(super) fn direct_global_plan(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        source_plan: &metadata::SourcePlan,
        banks: &mut Banks,
        snapshot: Option<&NativeRootSnapshot>,
        failures: &StorageFailures,
    ) -> Result<Result<Plan, Fallback>, Error> {
        let analysis = &source_plan.analysis;
        let info = analysis.program;
        let roots = snapshot.map(|snapshot| &snapshot.roots);
        let mut facts = Facts {
            unresolved: analysis.unresolved_global_access,
            candidates: roots.map_or(0, |roots| roots.len() as u64),
            ..Default::default()
        };
        if self.command_cursor.is_none() {
            facts.unresolved |= analysis.global_access;
        }
        let mut pointers = match pointers::Pointers::collect(roots, info, facts.unresolved) {
            Ok(pointers) => pointers,
            Err(reason) => return Ok(Err(reason)),
        };
        let groups = roots.and_then(|roots| roots.iter().next().and_then(|root| root.groups));
        if let Err(reason) = pointers.resolve(self, source, info, banks, groups) {
            return Ok(Err(reason));
        }
        let mut hints = Hints::new(&source_plan.hint_keys);
        let mut ranges = Vec::with_capacity(facts.candidates as usize);
        let mut fallback_windows = Vec::new();
        for root in roots.into_iter().flat_map(|roots| roots.iter()) {
            if let Some(proof) = &root.proof {
                let pointer = pointers.get(&proof.origin);
                hints.observe(
                    &proof.origin,
                    (pointer == proof.pointer
                        && root.range.is_some()
                        && (root.captured_cpu || root.declared))
                        .then_some(pointer),
                );
                if pointer != proof.pointer {
                    facts.proof_counts[3] += 1;
                    facts.unresolved |= root.access;
                    continue;
                }
            }
            let Some(mut range) = root
                .range
                .filter(|_| root.captured_cpu || root.declared || root.ordered_gpu)
            else {
                facts.proof_counts[2] += 1;
                facts.unresolved |= root.access;
                continue;
            };
            if let Some(proof) = &root.proof
                && proof.leaf
                && root.access & !facts.unresolved != 0
            {
                facts.proof_counts[0] += 1;
                if !root.declared {
                    facts.proof_counts[5] += 1;
                    facts.unresolved |= root.access;
                } else if proof.origin.extent.bytes == 0
                    || proof.origin.extent.displacement.is_none()
                {
                    facts.proof_counts[4] += 1;
                    facts.unresolved |= root.access;
                } else {
                    let displacement = proof.origin.extent.displacement.as_ref().unwrap();
                    if !displacement.terms.is_empty() {
                        return Ok(Err(Fallback::ScalarBounds));
                    }
                    let offsets = n::OffsetRange {
                        min: displacement.constant,
                        max: displacement.constant,
                    };
                    if let Some(covered) =
                        window::covered(proof.pointer, proof.origin.extent.bytes, range, offsets)
                    {
                        facts.proof_counts[1] += 1;
                        if covered.size < range.size && !failures.unavailable(range) {
                            facts.narrowed[0] += 1;
                            facts.narrowed[1] = facts.narrowed[1].saturating_add(range.size);
                            facts.narrowed[2] = facts.narrowed[2].saturating_add(covered.size);
                            range = covered;
                        }
                    } else {
                        facts.proof_counts[5] += 1;
                        match window::possible(proof.pointer, proof.origin.extent.bytes, offsets) {
                            Some(window) => fallback_windows.push((window, root.access)),
                            None => facts.unresolved |= root.access,
                        }
                        self.native_scalar_bounds.reject(
                            source.identity(),
                            proof,
                            range,
                            offsets,
                            groups,
                            self.command_cursor,
                        );
                    }
                }
            }
            ranges.push((range, root.access));
        }
        if facts.candidates == 0
            && (!analysis.global_roots.is_empty() || !analysis.indexed_global_roots.is_empty())
        {
            facts.unresolved |= analysis.global_access;
        }
        if facts.unresolved != 0 || !fallback_windows.is_empty() {
            ranges.extend(
                self.global_bound_ranges(info)
                    .map(|range| {
                        (
                            range,
                            window::fallback_access(range, facts.unresolved, &fallback_windows),
                        )
                    })
                    .filter(|(_, access)| *access != 0),
            );
        }
        facts.unresolved |= fallback_windows
            .iter()
            .fold(0, |bits, (_, access)| bits | access);
        // These are fresh logical windows. Physical mapping, dependency/input
        // admission, writer footprints and executed fault guards stay ordinary.
        Plan::finish(runtime, failures, ranges, hints, facts).map(Ok)
    }
}
