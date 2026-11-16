//! Build a fresh logical access plan from this operation's original queued roots.
use super::plan::{Facts, Plan};
use super::*;
use crate::native::asynchronous::NativeRoot;

impl Executor {
    pub(super) fn build_global_plan(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        source_plan: &metadata::SourcePlan,
        banks: &mut Banks,
        mut roots: Vec<NativeRoot>,
        transients: &mut Vec<u64>,
        fault_context: &mut storage_fault::NativeContext,
        failures: &crate::native::asynchronous::StorageFailures,
    ) -> Result<Plan, Error> {
        let analysis = &source_plan.analysis;
        let info = analysis.program;
        let stage = info.stage.nvn_index();
        let cursor = self.command_cursor.map(|(_, _, cursor)| cursor);
        self.resolve_deferred_native_roots(runtime, source, info, banks, &mut roots, transients)?;
        let candidates = roots.len() as u64;
        let mut hints = Hints::new(&source_plan.hint_keys);
        let mut proof_counts = [0u64; 6];
        let mut narrowed = [0u64; 3];
        let mut unresolved = analysis.unresolved_global_access;
        let mut fallback_windows = Vec::new();
        if cursor.is_none() {
            unresolved |= analysis.global_access;
        }
        let cached_bounds = std::mem::take(&mut self.native_scalar_bounds);
        let mut values = values::Words::new(
            self,
            runtime,
            source,
            info,
            banks,
            roots.first().and_then(|root| root.groups),
            cached_bounds,
        );
        for root in &mut roots {
            let mut matched_pointer = None;
            if let Some(proof) = &root.proof {
                let pointer = values.pointer(proof)?;
                hints.observe(
                    &proof.origin,
                    pointer.filter(|pointer| {
                        *pointer == proof.pointer
                            && root.range.is_some()
                            && (root.captured_cpu || root.declared)
                    }),
                );
                if let Some(receipt) = &mut root.receipt {
                    receipt.replay_pointer = pointer;
                }
                if pointer.is_none()
                    && root.captured_cpu
                    && let Some(range) = root.range
                    && let Some(range) = values.candidate_range(proof, range)?
                {
                    // Allocation admission is not a pointer/extent proof.
                    // The executed address must still pass the GPU guard.
                    proof_counts[2] += 1;
                    unresolved |= root.access;
                    root.range = Some(range);
                    if let Some(receipt) = &mut root.receipt {
                        receipt.replay = "gpu-opaque-captured-candidate";
                    }
                    continue;
                }
                if pointer != Some(proof.pointer) {
                    if let Some(receipt) = &mut root.receipt {
                        receipt.replay = if pointer.is_some() {
                            "pointer-changed"
                        } else {
                            "pointer-unavailable"
                        };
                    }
                    proof_counts[if pointer.is_some() { 3 } else { 2 }] += 1;
                    unresolved |= root.access;
                    root.range = None;
                    root.captured_cpu = false;
                    root.declared = false;
                    continue;
                }
                if let Some(receipt) = &mut root.receipt {
                    receipt.replay = "pointer-matched";
                }
                matched_pointer = pointer;
            }
            if root.range.is_none() || !(root.captured_cpu || root.declared || root.ordered_gpu) {
                proof_counts[2] += 1;
                unresolved |= root.access;
            } else if let Some(proof) = &root.proof
                && proof.leaf
                && root.access & !unresolved != 0
            {
                proof_counts[0] += 1;
                let verdict = if root.declared {
                    values.check_extent(proof, root.range.unwrap(), matched_pointer)?
                } else {
                    values::Proof::OutsideAllocation { reachable: None }
                };
                if let Some(receipt) = &mut root.receipt {
                    receipt.replay = match verdict {
                        values::Proof::Covered { .. } => "extent-covered",
                        values::Proof::MissingInputs => "extent-inputs-missing",
                        values::Proof::PointerChanged => "pointer-changed",
                        values::Proof::UnboundedOffset => "extent-unbounded",
                        values::Proof::OutsideAllocation { .. } => "outside-allocation",
                    };
                }
                let counter = match verdict {
                    values::Proof::Covered { .. } => 1,
                    values::Proof::MissingInputs => 2,
                    values::Proof::PointerChanged => 3,
                    values::Proof::UnboundedOffset => 4,
                    values::Proof::OutsideAllocation { .. } => 5,
                };
                proof_counts[counter] += 1;
                if let values::Proof::Covered { address, bytes } = verdict {
                    let original = root.range.ok_or(Error::Argument)?;
                    if bytes < original.size {
                        let unavailable = failures.unavailable(original);
                        if !unavailable {
                            // Keep pointer/geometry proofs and the original
                            // unavailable-binding witness. Narrow only this
                            // proven leaf; unresolved alternatives stay whole.
                            root.range = Some(Range {
                                address,
                                size: bytes,
                            });
                            narrowed[0] += 1;
                            narrowed[1] = narrowed[1].saturating_add(original.size);
                            narrowed[2] = narrowed[2].saturating_add(bytes);
                        }
                    }
                } else if let values::Proof::OutsideAllocation {
                    reachable: Some((address, size)),
                } = verdict
                {
                    // This matched pointer and complete displacement domain
                    // can reach alternatives beyond its declared allocation,
                    // but cannot create writes to disjoint lower/upper objects.
                    fallback_windows.push((Range { address, size }, root.access));
                } else {
                    unresolved |= root.access;
                }
            }
        }
        fault_context.root_receipts(&roots);
        self.native_scalar_bounds = values.into_bounds();
        if roots.is_empty()
            && (!analysis.global_roots.is_empty() || !analysis.indexed_global_roots.is_empty())
        {
            unresolved |= analysis.global_access;
        }
        let storage_count = usize::from(info.driver.storage_buffers);
        let uniform_count = usize::from(info.driver.uniform_buffers);
        let mut ranges: Vec<_> = self.ssbos[stage][..storage_count]
            .iter()
            .chain(&self.ubos[stage][..uniform_count])
            .copied()
            .map(|range| {
                (
                    range,
                    window::fallback_access(range, unresolved, &fallback_windows),
                )
            })
            .filter(|(_, access)| *access != 0)
            .collect();
        // Texel image candidates retain their existing conservative global
        // permissions. Only ordinary bound alternatives used these windows.
        unresolved |= fallback_windows
            .iter()
            .fold(0, |bits, (_, access)| bits | access);
        ranges.extend(
            roots
                .into_iter()
                .filter(|root| root.captured_cpu || root.declared || root.ordered_gpu)
                .filter_map(|root| root.range.map(|range| (range, root.access))),
        );
        Plan::finish(
            runtime,
            failures,
            ranges,
            hints,
            Facts {
                unresolved,
                candidates,
                proof_counts,
                narrowed,
            },
        )
    }
}
