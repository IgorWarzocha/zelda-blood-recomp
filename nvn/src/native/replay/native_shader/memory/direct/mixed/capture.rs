//! Capture compiles fixed rows without evaluating any scalar expression.
use super::*;
use crate::native::DeviceSession;

impl PreparedMixedGlobals {
    pub(in crate::native) fn capture<'a>(
        runtime: &DeviceSession,
        source: [u8; 32],
        analysis: &n::Analysis,
        roots: impl Iterator<Item = &'a NativeRoot>,
        keys: &[(u8, u32)],
        failures: &StorageFailures,
    ) -> Option<Self> {
        let roots: Vec<_> = roots.collect();
        let fixed: Vec<_> = roots.iter().map(|root| static_row(root)).collect();
        let static_rows = fixed.iter().filter(|&&fixed| fixed).count();
        if analysis.unresolved_global_access & !ACCESS_MASK != 0
            || static_rows == 0
            || static_rows == roots.len()
        {
            return None;
        }
        let mut pointers = vec![None; keys.len()];
        for root in &roots {
            let Some(proof) = &root.proof else { continue };
            let at = keys
                .binary_search(&(proof.origin.bank, proof.origin.byte))
                .ok()?;
            if pointers[at].is_some_and(|pointer| pointer != proof.pointer) {
                return None;
            }
            pointers[at] = Some(proof.pointer);
        }
        let pointers = pointers.into_iter().collect::<Option<Box<[_]>>>()?;
        let hint_keys = analysis.global_hint_keys();
        let mut runs = Vec::new();
        let mut dynamic = Vec::new();
        let mut steps = Vec::new();
        let mut at = 0;
        while at < roots.len() {
            if !fixed[at] {
                steps.push(Step::Dynamic(dynamic.len()));
                dynamic.push(roots[at].clone());
                at += 1;
                continue;
            }
            let end = at + fixed[at..].iter().take_while(|&&fixed| fixed).count();
            steps.push(Step::Static(runs.len()));
            runs.push(Run::capture(
                runtime,
                analysis,
                &hint_keys,
                &roots[at..end],
                keys,
                &pointers,
                failures,
            )?);
            at = end;
        }
        let mapping = runtime.pool_catalog().ok()?.mapping_generation();
        if runs
            .iter()
            .flat_map(|run| &run.outcomes)
            .any(|outcome| outcome.mapped.mapping != mapping)
        {
            return None;
        }
        Some(Self {
            source,
            pointers,
            failures: failures.clone(),
            mapping,
            groups: roots.first().and_then(|root| root.groups),
            steps: steps.into_boxed_slice(),
            runs: runs.into_boxed_slice(),
            dynamic: dynamic.into_boxed_slice(),
            static_rows: static_rows as u64,
        })
    }
}

impl Run {
    fn capture(
        runtime: &DeviceSession,
        analysis: &n::Analysis,
        hint_keys: &[n::GlobalHintKey],
        roots: &[&NativeRoot],
        keys: &[(u8, u32)],
        pointers: &[u64],
        failures: &StorageFailures,
    ) -> Option<Self> {
        let mut outcomes: Vec<Outcome> = Vec::with_capacity(4);
        let mut mapped: Vec<(Vec<(Range, u32)>, Arc<Mapped>)> = Vec::new();
        let mut hints = None;
        let relevant = roots.iter().fold(0, |bits, root| bits | root.access);
        for unresolved in 0..4 {
            if let Some(outcome) = outcomes.get((unresolved & relevant) as usize) {
                let mut facts = outcome.facts;
                facts.unresolved |= unresolved & !relevant;
                outcomes.push(Outcome {
                    facts,
                    mapped: outcome.mapped.clone(),
                });
                continue;
            }
            let mut logical = logical::build(
                analysis,
                hint_keys,
                roots.iter().copied(),
                Facts {
                    unresolved,
                    candidates: roots.len() as u64,
                    ..Default::default()
                },
                failures,
                |origin| pointers[keys.binary_search(&(origin.bank, origin.byte)).unwrap()],
                std::iter::empty(),
                |_, _, _| Err(Fallback::Diagnostic),
            )
            .ok()?;
            Plan::deduplicate(&mut logical.ranges);
            let owner = if let Some((_, owner)) = mapped.iter().find(|(ranges, _)| {
                ranges
                    .iter()
                    .map(|(r, a)| (r.address, r.size, a))
                    .eq(logical.ranges.iter().map(|(r, a)| (r.address, r.size, a)))
            }) {
                owner.clone()
            } else {
                let (bindings, parts, mapping) =
                    bindings::coalesced(runtime, failures, logical.ranges.clone()).ok()?;
                let owner = Arc::new(Mapped {
                    bindings,
                    parts,
                    mapping,
                });
                mapped.push((logical.ranges, owner.clone()));
                owner
            };
            if hints.is_none() {
                // Pointer/hint observations do not depend on the unresolved
                // mask. Retain only touched slots once for this whole run.
                hints = Some(logical.hints.into_candidates().updates());
            }
            outcomes.push(Outcome {
                facts: logical.facts,
                mapped: owner,
            });
        }
        Some(Self {
            outcomes: outcomes.try_into().ok()?,
            hints: hints?,
        })
    }
}

fn static_row(root: &NativeRoot) -> bool {
    if root.access & !ACCESS_MASK != 0 {
        return false;
    }
    let Some(proof) = &root.proof else {
        return true;
    };
    if !proof.leaf || !root.declared {
        return true;
    }
    let Some(range) = root.range else { return true };
    let Some(displacement) = &proof.origin.extent.displacement else {
        return true;
    };
    if proof.origin.extent.bytes == 0 {
        return true;
    }
    if !displacement.terms.is_empty() {
        return false;
    }
    // A rejected fixed window owns a live diagnostic. Rebuild that row at the
    // original position instead of suppressing or moving its reporting.
    window::covered(
        proof.pointer,
        proof.origin.extent.bytes,
        range,
        n::OffsetRange {
            min: displacement.constant,
            max: displacement.constant,
        },
    )
    .is_some()
}
