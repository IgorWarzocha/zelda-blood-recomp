//! Logical root windows shared by capture preparation and fresh replay fallback.
use super::*;
use crate::native::asynchronous::{NativeRoot, NativeRootProof};

pub(super) struct Logical<'a> {
    pub facts: Facts,
    pub ranges: Vec<(Range, u32)>,
    pub hints: Hints<'a>,
    pub bound_inputs: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build<'a, 'r>(
    analysis: &n::Analysis,
    hint_keys: &'a [n::GlobalHintKey],
    roots: impl Iterator<Item = &'r NativeRoot>,
    mut facts: Facts,
    failures: &StorageFailures,
    mut pointer: impl FnMut(&n::GlobalRoot) -> u64,
    bound_ranges: impl Iterator<Item = Range>,
    mut reject: impl FnMut(&NativeRootProof, Range, n::OffsetRange) -> Result<(), Fallback>,
) -> Result<Logical<'a>, Fallback> {
    let mut hints = Hints::new(hint_keys);
    let mut ranges = Vec::with_capacity(facts.candidates as usize);
    let mut fallback_windows = Vec::new();
    for root in roots {
        if let Some(proof) = &root.proof {
            let pointer = pointer(&proof.origin);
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
            } else if proof.origin.extent.bytes == 0 || proof.origin.extent.displacement.is_none() {
                facts.proof_counts[4] += 1;
                facts.unresolved |= root.access;
            } else {
                let displacement = proof.origin.extent.displacement.as_ref().unwrap();
                if !displacement.terms.is_empty() {
                    return Err(Fallback::ScalarBounds);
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
                    reject(proof, range, offsets)?;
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
    let bound_inputs = facts.unresolved != 0 || !fallback_windows.is_empty();
    if bound_inputs {
        ranges.extend(
            bound_ranges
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
    Ok(Logical {
        facts,
        ranges,
        hints,
        bound_inputs,
    })
}
