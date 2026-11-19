//! Capture owns immutable window/mapping work, never a live GPU admission.
use super::*;
use crate::native::asynchronous::NativeRoot;

pub(in crate::native) struct PreparedGlobals {
    source: [u8; 32],
    pointers: Box<[u64]>,
    bounds: Option<Box<[Range]>>,
    failures: StorageFailures,
    plan: Plan,
}

impl PreparedGlobals {
    pub(in crate::native::replay::native_shader) fn tape_reads(
        &self,
        mapping: u64,
    ) -> Option<impl Iterator<Item = crate::native::virtual_pool::Span> + '_> {
        (self.plan.mapping == mapping && self.plan.tape_readable())
            .then(|| self.plan.bindings.iter().map(|binding| binding.physical))
    }

    pub(in crate::native::replay::native_shader) fn same_tape_plan(&self, other: &Self) -> bool {
        self.source == other.source
            && self.failures.same_capture(&other.failures)
            && self.pointers == other.pointers
            && match (self.bounds.as_deref(), other.bounds.as_deref()) {
                (Some(a), Some(b)) => a
                    .iter()
                    .map(|r| (r.address, r.size))
                    .eq(b.iter().map(|r| (r.address, r.size))),
                (None, None) => true,
                _ => false,
            }
            && self.plan.same_tape_reads(&other.plan)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn capture<'a>(
        runtime: &Runtime,
        source: [u8; 32],
        analysis: &n::Analysis,
        roots: impl Iterator<Item = &'a NativeRoot> + Clone,
        keys: &[(u8, u32)],
        bounds: Box<[Range]>,
        failures: &StorageFailures,
    ) -> Option<Self> {
        let mut pointers = vec![None; keys.len()];
        let mut candidates = 0;
        for root in roots.clone() {
            candidates += 1;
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
        let logical = logical::build(
            analysis,
            &hint_keys,
            roots,
            Facts {
                unresolved: analysis.unresolved_global_access,
                candidates,
                ..Default::default()
            },
            failures,
            |origin| pointers[keys.binary_search(&(origin.bank, origin.byte)).unwrap()],
            bounds.iter().copied(),
            // Preserve rejected-extent reporting at the actual command. Such
            // consumers keep ordinary direct planning and its diagnostics.
            |_, _, _| Err(Fallback::Diagnostic),
        )
        .ok()?;
        let bound_inputs = logical.bound_inputs;
        // Mapping failures still belong to ordinary replay. Preparation does
        // not surface errors early or turn an unavailable object into success.
        let mut plan = Plan::finish(
            runtime,
            failures,
            logical.ranges,
            logical.hints,
            logical.facts,
        )
        .ok()?;
        plan.hints.share();
        Some(Self {
            source,
            pointers,
            bounds: bound_inputs.then_some(bounds),
            failures: failures.clone(),
            plan,
        })
    }

    pub(super) fn matches(
        &self,
        runtime: &Runtime,
        source: [u8; 32],
        failures: &StorageFailures,
        pointers: &[u64],
        bounds: impl Iterator<Item = Range>,
    ) -> Result<bool, Error> {
        if source != self.source
            || pointers != &*self.pointers
            || !self.failures.same_capture(failures)
            || self.bounds.as_ref().is_some_and(|captured| {
                !captured
                    .iter()
                    .map(|range| (range.address, range.size))
                    .eq(bounds.map(|range| (range.address, range.size)))
            })
        {
            return Ok(false);
        }
        // One exact catalog generation replaces all original start, bounds
        // and mapping walks. Admission still checks current byte authority,
        // native producers, aliases, residency, copies and executed faults.
        Ok(runtime.pool_catalog()?.mapping_generation() == self.plan.mapping)
    }

    pub(super) fn plan(&self) -> &Plan {
        &self.plan
    }

    pub(in crate::native) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.pointers.len() * std::mem::size_of::<u64>()
            + self
                .bounds
                .as_ref()
                .map_or(0, |bounds| std::mem::size_of_val(&**bounds))
            + self.plan.bindings.capacity() * std::mem::size_of::<bindings::Binding>()
            + self.plan.hints.retained_bytes()
    }
}
