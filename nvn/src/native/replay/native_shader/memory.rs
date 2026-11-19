//! Source-proven global consumers and exact per-interval native permissions.
use super::*;
mod bindings;
mod bounds;
mod capability;
pub(in crate::native::replay) use bounds::Bounds;
mod hints;
mod image_handles;
pub(super) use hints::Hints;
pub(super) use image_handles::resolve as image_handle_values;
mod deferred;
mod direct;
pub(in crate::native) use direct::{PreparedGlobals, PreparedMixedGlobals};
mod local;
mod plan;
mod planning;
mod values;
mod window;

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
        readonly: Option<&ReadOnlyInputs>,
    ) -> Result<(u32, Hints<'a>, bool), Error> {
        let analysis = &source_plan.analysis;
        if capability::unused(analysis.global_access) {
            // Every actual global load/store/atomic contributes to this
            // compiler union, including unresolved addresses. Constants and
            // typed images have separate live admission in the caller.
            return Ok((0, Hints::new(&source_plan.hint_keys), true));
        }
        let mut timing =
            super::super::phase_profile::Span::begin("native-global", "original-roots");
        timing.resource(serial, source.code().len() as u64);
        let info = analysis.program;
        let stage = info.stage.nvn_index();
        let cursor = self.command_cursor.map(|(_, _, cursor)| cursor);
        let snapshot = runtime.queued_native_root_snapshot(serial, stage, cursor)?;
        let failures = snapshot
            .as_ref()
            .map(|snapshot| snapshot.failures.clone())
            .unwrap_or_default();
        timing.advance("logical-plan");
        let plan = match self.direct_global_plan(
            runtime,
            source,
            source_plan,
            banks,
            snapshot.as_ref(),
            &failures,
        )? {
            Ok(plan) => {
                timing.advance("diagnostics-hints");
                direct::record(None, plan.facts.candidates, plan.is_captured());
                plan
            }
            Err(reason) => {
                timing.advance("diagnostics-hints");
                direct::record(Some(reason), 0, false);
                timing.advance("logical-plan");
                let mixed = if matches!(reason, direct::Fallback::ScalarBounds)
                    && let Some(snapshot) = &snapshot
                {
                    self.mixed_global_plan(
                        runtime,
                        source,
                        source_plan,
                        banks,
                        snapshot,
                        &failures,
                    )?
                } else {
                    None
                };
                let plan = if let Some(plan) = mixed {
                    plan
                } else {
                    let roots = snapshot
                        .as_ref()
                        .map_or_else(Vec::new, |snapshot| snapshot.roots.materialise());
                    self.build_global_plan(
                        runtime,
                        source,
                        source_plan,
                        banks,
                        roots,
                        transients,
                        fault_context,
                        &failures,
                    )?
                };
                direct::Selected::Fresh(plan)
            }
        };
        timing.advance("binding-input-admission");
        // READ windows normally coalesce to disjoint intervals. Keep the pool
        // path if an unusual overlapping logical mapping survived that union.
        let readonly = readonly.filter(|_| plan.disjoint);
        for prepared in &plan.bindings {
            let binding = admission.range_prepared(
                self,
                runtime,
                prepared.range,
                transients,
                prepared
                    .start_checked
                    .then_some((prepared.mapping, prepared.physical)),
                readonly.filter(|_| prepared.access & n::ACCESS_WRITE == 0),
                InputKind::Global,
            )?;
            let write = prepared.access & n::ACCESS_WRITE != 0;
            let physical = self.native_use(binding, write, info.stage, uses)?;
            diagnostic_constants.memory_source(physical, binding);
            spans.push(n::MemorySpan {
                guest: prepared.range.address,
                physical,
                bytes: binding.2,
                access: prepared.access,
            });
            if write {
                written.push(binding);
            }
        }
        timing.advance("diagnostics-hints");
        let bound = self
            .global_bound_ranges(info)
            .filter(|range| range.address != 0 && range.size != 0)
            .fold((0u64, 0u64), |(count, bytes), range| {
                (count + 1, bytes.saturating_add(range.size))
            });
        plan.record(source.identity(), serial, analysis, bound, written);
        let tape_readable = plan.is_captured() && plan.tape_readable();
        Ok((
            plan.facts.unresolved,
            Hints::from_candidates(&source_plan.hint_keys, plan.into_hints()),
            tape_readable,
        ))
    }

    fn global_bound_ranges(
        &self,
        info: n::ProgramInfo,
    ) -> impl Iterator<Item = Range> + Clone + '_ {
        let stage = info.stage.nvn_index();
        self.ssbos[stage][..usize::from(info.driver.storage_buffers)]
            .iter()
            .chain(&self.ubos[stage][..usize::from(info.driver.uniform_buffers)])
            .copied()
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
