//! The ordinary mutable root transition, shared by full and mixed planning.
use super::*;

pub(in crate::native::replay::native_shader::memory) fn resolve(
    root: &mut NativeRoot,
    values: &mut values::Words<'_>,
    failures: &crate::native::asynchronous::StorageFailures,
    hints: &mut Hints<'_>,
    facts: &mut Facts,
    fallback_windows: &mut Vec<(Range, u32)>,
) -> Result<(), Error> {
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
            facts.proof_counts[2] += 1;
            facts.unresolved |= root.access;
            root.range = Some(range);
            if let Some(receipt) = &mut root.receipt {
                receipt.replay = "gpu-opaque-captured-candidate";
            }
            return Ok(());
        }
        if pointer != Some(proof.pointer) {
            if let Some(receipt) = &mut root.receipt {
                receipt.replay = if pointer.is_some() {
                    "pointer-changed"
                } else {
                    "pointer-unavailable"
                };
            }
            facts.proof_counts[if pointer.is_some() { 3 } else { 2 }] += 1;
            facts.unresolved |= root.access;
            root.range = None;
            root.captured_cpu = false;
            root.declared = false;
            return Ok(());
        }
        if let Some(receipt) = &mut root.receipt {
            receipt.replay = "pointer-matched";
        }
        matched_pointer = pointer;
    }
    if root.range.is_none() || !(root.captured_cpu || root.declared || root.ordered_gpu) {
        facts.proof_counts[2] += 1;
        facts.unresolved |= root.access;
    } else if let Some(proof) = &root.proof
        && proof.leaf
        && root.access & !facts.unresolved != 0
    {
        facts.proof_counts[0] += 1;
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
        facts.proof_counts[counter] += 1;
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
                    facts.narrowed[0] += 1;
                    facts.narrowed[1] = facts.narrowed[1].saturating_add(original.size);
                    facts.narrowed[2] = facts.narrowed[2].saturating_add(bytes);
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
            facts.unresolved |= root.access;
        }
    }
    Ok(())
}
