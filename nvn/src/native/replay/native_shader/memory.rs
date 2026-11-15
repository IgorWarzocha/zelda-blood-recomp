//! Source-proven global consumers and exact per-interval native permissions.
use super::*;
mod bounds;
mod deferred;
pub(in crate::native::replay) use bounds::Bounds;
mod hints;
pub(super) use hints::Hints;
mod values;

impl Executor {
    pub(super) fn native_global_spans<'a>(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        source: &n::Source,
        source_plan: &'a metadata::SourcePlan,
        banks: &mut Banks,
        uses: &mut Vec<vk::NativeBufferUse>,
        written: &mut Vec<(u64, u64, u64)>,
        spans: &mut Vec<n::MemorySpan>,
        diagnostic_constants: &mut crate::native::frame_dump::physical::Constants,
        transients: &mut Vec<u64>,
        fault_context: &mut storage_fault::NativeContext,
        admission: &mut Admission,
    ) -> Result<(u32, Hints<'a>), Error> {
        let analysis = &source_plan.analysis;
        let info = analysis.program;
        let stage = info.stage.nvn_index();
        let bound = self.ssbos[stage][..usize::from(info.driver.storage_buffers)]
            .iter()
            .chain(&self.ubos[stage][..usize::from(info.driver.uniform_buffers)]);
        let (bound_ranges, bound_bytes) = bound
            .filter(|range| range.address != 0 && range.size != 0)
            .fold((0u64, 0u64), |(count, bytes), range| {
                (count + 1, bytes.saturating_add(range.size))
            });
        let cursor = self.command_cursor.map(|(_, _, cursor)| cursor);
        let mut roots = runtime.queued_native_roots_at(serial, stage, cursor)?;
        self.resolve_deferred_native_roots(runtime, source, info, banks, &mut roots, transients)?;
        let candidates = roots.len() as u64;
        let mut hints = Hints::new(&source_plan.hint_keys);
        let mut proof_counts = [0u64; 6];
        let mut narrowed = [0u64; 3];
        let mut capture_failures = std::collections::HashMap::new();
        let mut unresolved = analysis.unresolved_global_access;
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
                    values.check(proof, root.range.unwrap())?
                } else {
                    values::Proof::OutsideAllocation
                };
                if let Some(receipt) = &mut root.receipt {
                    receipt.replay = match verdict {
                        values::Proof::Covered { .. } => "extent-covered",
                        values::Proof::MissingInputs => "extent-inputs-missing",
                        values::Proof::PointerChanged => "pointer-changed",
                        values::Proof::UnboundedOffset => "extent-unbounded",
                        values::Proof::OutsideAllocation => "outside-allocation",
                    };
                }
                let counter = match verdict {
                    values::Proof::Covered { .. } => 1,
                    values::Proof::MissingInputs => 2,
                    values::Proof::PointerChanged => 3,
                    values::Proof::UnboundedOffset => 4,
                    values::Proof::OutsideAllocation => 5,
                };
                proof_counts[counter] += 1;
                if let values::Proof::Covered { address, bytes } = verdict {
                    let original = root.range.ok_or(Error::Argument)?;
                    if bytes < original.size {
                        let key = (original.address, original.size);
                        let unavailable = match capture_failures.get(&key) {
                            Some(&unavailable) => unavailable,
                            None => {
                                let unavailable =
                                    runtime.captured_storage_failure(original)?.is_some();
                                capture_failures.insert(key, unavailable);
                                unavailable
                            }
                        };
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
        if analysis.global_access != 0 {
            let storage_count = usize::from(info.driver.storage_buffers);
            let uniform_count = usize::from(info.driver.uniform_buffers);
            let mut ranges: Vec<_> = self.ssbos[stage][..storage_count]
                .iter()
                .chain(&self.ubos[stage][..uniform_count])
                .copied()
                .filter(|_| unresolved != 0)
                .map(|range| (range, unresolved))
                .collect();
            ranges.extend(
                roots
                    .into_iter()
                    .filter(|root| root.captured_cpu || root.declared || root.ordered_gpu)
                    .filter_map(|root| root.range.map(|range| (range, root.access))),
            );
            // Consumer proofs stay independent above. Binding preparation is
            // allocation work: repeated consumers share its exact queued owner,
            // with the union of their permissions, never a widened allocation.
            ranges.sort_unstable_by_key(|(range, _)| (range.address, range.size));
            ranges.dedup_by(|(range, access), (previous, permissions)| {
                if range.address == previous.address && range.size == previous.size {
                    *permissions |= *access;
                    true
                } else {
                    false
                }
            });
            for (range, access) in ranges {
                if range.address == 0 || range.size == 0 {
                    continue;
                }
                if runtime.captured_storage_failure(range)?.is_some() {
                    continue;
                }
                let mapping = match runtime.gpu_spans(range.address, range.size) {
                    Ok(mapping) => mapping,
                    Err(error) if unavailable_memory(&error) => continue,
                    Err(error) => return Err(error),
                };
                let mut guest = range.address;
                for mapping in mapping {
                    let binding = admission.range(
                        self,
                        runtime,
                        Range {
                            address: guest,
                            size: mapping.size,
                        },
                        transients,
                    )?;
                    let write = access & n::ACCESS_WRITE != 0;
                    let physical = self.native_use(binding, write, info.stage, uses)?;
                    diagnostic_constants.memory_source(physical, binding);
                    spans.push(n::MemorySpan {
                        guest,
                        physical,
                        bytes: binding.2,
                        access,
                    });
                    if write {
                        written.push(binding);
                    }
                    guest = guest.checked_add(mapping.size).ok_or(Error::Argument)?;
                }
            }
        }
        images::record_root_proofs(
            source.identity(),
            serial,
            analysis.unresolved_global_access,
            candidates,
            proof_counts[0],
            proof_counts[1],
            proof_counts[2],
            proof_counts[3],
            proof_counts[4],
            proof_counts[5],
            narrowed,
        );
        images::record_buffer_admission(
            source.identity(),
            serial,
            analysis.global_access,
            unresolved,
            bound_ranges,
            bound_bytes,
            written.len() as u64,
            written
                .iter()
                .fold(0u64, |bytes, binding| bytes.saturating_add(binding.2)),
        );
        Ok((unresolved, hints))
    }
}

pub(super) fn normalize_spans(spans: &mut Vec<n::MemorySpan>) -> Result<(), Error> {
    spans.sort_by_key(|span| span.guest);
    let mut out: Vec<n::MemorySpan> = Vec::with_capacity(spans.len());
    for span in spans.drain(..) {
        if let Some(last) = out.last_mut() {
            let end = last.guest.checked_add(last.bytes).ok_or(Error::Argument)?;
            if span.guest <= end {
                let expected = last
                    .physical
                    .checked_add(span.guest - last.guest)
                    .ok_or(Error::Argument)?;
                if expected != span.physical {
                    if span.guest == end {
                        out.push(span);
                        continue;
                    }
                    return Err(Error::Unsupported("one native operation aliases a guest interval through distinct physical owners".into()));
                }
                last.bytes = end.max(span.guest.checked_add(span.bytes).ok_or(Error::Argument)?)
                    - last.guest;
                last.access |= span.access;
                continue;
            }
        }
        out.push(span);
    }
    *spans = out;
    Ok(())
}
