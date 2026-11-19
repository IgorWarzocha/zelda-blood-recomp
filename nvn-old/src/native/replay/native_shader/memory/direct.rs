//! Fixed-displacement source consumers with fresh CPU-owned bank parameters.
use super::plan::{Facts, Plan};
use super::*;
use crate::native::DeviceSession;
use crate::native::asynchronous::{NativeRootSnapshot, StorageFailures};
mod diagnostics;
mod logical;
mod mixed;
pub(in crate::native) use mixed::PreparedMixedGlobals;
mod prepared;
pub(in crate::native) use prepared::PreparedGlobals;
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
    pub(super) fn direct_global_plan<'a>(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        source_plan: &metadata::SourcePlan,
        banks: &mut Banks,
        snapshot: Option<&'a NativeRootSnapshot>,
        failures: &StorageFailures,
    ) -> Result<Result<Selected<'a>, Fallback>, Error> {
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
        let mut pointers = match pointers::Pointers::collect(roots, facts.unresolved) {
            Ok(pointers) => pointers,
            Err(reason) => return Ok(Err(reason)),
        };
        let groups = roots.and_then(|roots| roots.iter().next().and_then(|root| root.groups));
        if let Err(reason) = pointers.resolve(self, source, info, banks, groups) {
            return Ok(Err(reason));
        }
        if let Some(prepared) = roots.and_then(|roots| roots.prepared_globals())
            && self.command_cursor.is_some()
            && prepared.matches(
                runtime,
                source.identity(),
                failures,
                pointers.values(),
                self.global_bound_ranges(info),
            )?
        {
            return Ok(Ok(Selected::Captured(prepared.plan())));
        }
        // The rejected-extent diagnostic mutates only its own owner. Borrow
        // bound alternatives directly instead of copying the binding tables.
        let stage = info.stage.nvn_index();
        let bounds = self.active.ssbos[stage][..usize::from(info.driver.storage_buffers)]
            .iter()
            .chain(&self.active.ubos[stage][..usize::from(info.driver.uniform_buffers)])
            .copied();
        let logical = match logical::build(
            analysis,
            &source_plan.hint_keys,
            roots.into_iter().flat_map(|roots| roots.iter()),
            facts,
            failures,
            |origin| pointers.get(origin),
            bounds,
            |proof, range, offsets| {
                self.native_scalar_bounds.reject(
                    source.identity(),
                    proof,
                    range,
                    offsets,
                    groups,
                    self.command_cursor,
                );
                Ok(())
            },
        ) {
            Ok(logical) => logical,
            Err(reason) => return Ok(Err(reason)),
        };
        Plan::finish(
            runtime,
            failures,
            logical.ranges,
            logical.hints,
            logical.facts,
        )
        .map(|plan| Ok(Selected::Fresh(plan)))
    }
}

pub(super) enum Selected<'a> {
    Captured(&'a Plan),
    Fresh(Plan),
}

impl std::ops::Deref for Selected<'_> {
    type Target = Plan;
    fn deref(&self) -> &Plan {
        match self {
            Self::Captured(plan) => plan,
            Self::Fresh(plan) => plan,
        }
    }
}

impl Selected<'_> {
    pub(super) fn is_captured(&self) -> bool {
        matches!(self, Self::Captured(_))
    }

    pub(super) fn into_hints(self) -> hints::Candidates {
        match self {
            Self::Captured(plan) => plan.hints.clone(),
            Self::Fresh(plan) => plan.hints,
        }
    }
}
