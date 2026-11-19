//! Only dynamic rows re-enter the ordinary mutable proof loop.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native::replay::native_shader::memory) fn mixed_global_plan(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        source_plan: &metadata::SourcePlan,
        banks: &mut Banks,
        snapshot: &NativeRootSnapshot,
        failures: &StorageFailures,
    ) -> Result<Option<Plan>, Error> {
        let Some(prepared) = snapshot.roots.prepared_mixed_globals() else {
            return Ok(None);
        };
        if self.command_cursor.is_none()
            || source.identity() != prepared.source
            || !failures.same_capture(&prepared.failures)
            || runtime.pool_catalog()?.mapping_generation() != prepared.mapping
        {
            return Ok(None);
        }
        let Some(keys) = snapshot.roots.scalar_operands() else {
            return Ok(None);
        };
        let info = source_plan.analysis.program;
        let mut pointers = pointers::Pointers::from_keys(keys);
        if pointers
            .resolve(self, source, info, banks, prepared.groups)
            .is_err()
            || pointers.values() != &*prepared.pointers
        {
            return Ok(None);
        }
        let mut facts = Facts {
            unresolved: source_plan.analysis.unresolved_global_access,
            candidates: prepared.static_rows + prepared.dynamic.len() as u64,
            ..Default::default()
        };
        let mut hints = Hints::new(&source_plan.hint_keys);
        let mut fallback_windows = Vec::new();
        let mut ranges = Vec::new();
        let mut retained = Vec::new();
        let mut retained_parts = 0;
        let bounds = std::mem::take(&mut self.native_scalar_bounds);
        let mut values =
            values::Words::new(self, runtime, source, info, banks, prepared.groups, bounds)
                .with_program(&source_plan.scalars);
        let result = (|| {
            for step in &prepared.steps {
                match *step {
                    Step::Static(at) => {
                        let run = &prepared.runs[at];
                        let Some(outcome) = run.outcomes.get(facts.unresolved as usize) else {
                            return Ok(false);
                        };
                        hints.apply(&run.hints);
                        facts.unresolved = outcome.facts.unresolved;
                        for (total, count) in facts
                            .proof_counts
                            .iter_mut()
                            .zip(outcome.facts.proof_counts)
                        {
                            *total += count;
                        }
                        for (total, count) in facts.narrowed.iter_mut().zip(outcome.facts.narrowed)
                        {
                            *total = total.saturating_add(count);
                        }
                        retained.extend(outcome.mapped.bindings.iter().cloned());
                        retained_parts += outcome.mapped.parts;
                    }
                    Step::Dynamic(at) => {
                        let mut root = prepared.dynamic[at].clone();
                        planning::row::resolve(
                            &mut root,
                            &mut values,
                            failures,
                            &mut hints,
                            &mut facts,
                            &mut fallback_windows,
                        )?;
                        if (root.captured_cpu || root.declared || root.ordered_gpu)
                            && let Some(range) = root.range
                        {
                            ranges.push((range, root.access));
                        }
                    }
                }
            }
            Ok::<_, Error>(true)
        })();
        // Failed discovery and a later catalogue rejection must not discard
        // completed scalar receipts before the unchanged ordinary fallback.
        self.native_scalar_bounds = values.into_bounds();
        if !result? {
            return Ok(None);
        }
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
        facts.unresolved |= fallback_windows
            .iter()
            .fold(0, |bits, (_, access)| bits | access);
        let plan = Plan::finish_prepared(
            runtime,
            failures,
            ranges,
            hints,
            facts,
            retained,
            prepared.mapping,
            retained_parts,
        )?;
        if plan.is_some() {
            record(prepared.static_rows, prepared.dynamic.len() as u64);
        }
        Ok(plan)
    }
}
