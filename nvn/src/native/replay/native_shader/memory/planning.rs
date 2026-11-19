//! Build a fresh logical access plan from this operation's original queued roots.
use super::plan::{Facts, Plan};
use super::*;
use crate::native::DeviceSession;
use crate::native::asynchronous::NativeRoot;
pub(super) mod row;

impl Executor {
    pub(super) fn build_global_plan(
        &mut self,
        runtime: &DeviceSession,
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
        self.resolve_deferred_native_roots(
            runtime,
            source,
            source_plan,
            banks,
            &mut roots,
            transients,
        )?;
        let candidates = roots.len() as u64;
        let mut hints = Hints::new(&source_plan.hint_keys);
        let mut facts = Facts {
            unresolved: analysis.unresolved_global_access,
            candidates,
            ..Default::default()
        };
        let mut fallback_windows = Vec::new();
        if cursor.is_none() {
            facts.unresolved |= analysis.global_access;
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
        )
        .with_program(&source_plan.scalars);
        let result = roots.iter_mut().try_for_each(|root| {
            row::resolve(
                root,
                &mut values,
                failures,
                &mut hints,
                &mut facts,
                &mut fallback_windows,
            )
        });
        self.native_scalar_bounds = values.into_bounds();
        result?;
        fault_context.root_receipts(&roots);
        if roots.is_empty()
            && (!analysis.global_roots.is_empty() || !analysis.indexed_global_roots.is_empty())
        {
            facts.unresolved |= analysis.global_access;
        }
        let storage_count = usize::from(info.driver.storage_buffers);
        let uniform_count = usize::from(info.driver.uniform_buffers);
        let mut ranges: Vec<_> = self.active.ssbos[stage][..storage_count]
            .iter()
            .chain(&self.active.ubos[stage][..uniform_count])
            .copied()
            .map(|range| {
                (
                    range,
                    window::fallback_access(range, facts.unresolved, &fallback_windows),
                )
            })
            .filter(|(_, access)| *access != 0)
            .collect();
        // Texel image candidates retain their existing conservative global
        // permissions. Only ordinary bound alternatives used these windows.
        facts.unresolved |= fallback_windows
            .iter()
            .fold(0, |bits, (_, access)| bits | access);
        ranges.extend(
            roots
                .into_iter()
                .filter(|root| root.captured_cpu || root.declared || root.ordered_gpu)
                .filter_map(|root| root.range.map(|range| (range, root.access))),
        );
        Plan::finish(runtime, failures, ranges, hints, facts)
    }
}
