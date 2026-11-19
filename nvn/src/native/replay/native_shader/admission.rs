//! Complete queued input admissions retain exact copy and comparison proofs.
use super::super::pools::{InputCopy, InputCopyReuse};
use super::*;
use crate::native::asynchronous::{CapturedInputPart, Declarations, NativeInputCut};
use crate::native::fast_map::FastMap;
use crate::native::virtual_pool::Span;
mod constant;
mod direct;
mod fixed;
mod geometry;
mod inputs;
mod reuse;
mod sources;

type Revision = (u64, u64, u64, usize);
type Command = (u64, u64, usize);
const LIMIT: usize = 4096;

#[derive(Default)]
// Storage preparation only: each consumer still proves its own access and
// registers physical uses, writes and a fresh stage fault ticket.
pub(in crate::native::replay) struct Admission {
    ranges: FastMap<Span, Admitted>,
    direct: direct::Selections,
    sources: sources::Sources,
    cut: Option<NativeInputCut>,
    declarations: Option<Arc<Declarations>>,
    live_geometry: geometry::Geometry,
    body: Option<vk::Recorded>,
    command: Option<Command>,
    operation_ranges: Vec<Span>,
    reused: u64,
    reused_aliases: u64,
    reused_commands: u64,
    reused_bodies: u64,
    reused_layouts: u64,
    reused_layouts_only: u64,
    baseline_holes: u64,
    baseline_reclaims: u64,
    mixed_retained: u64,
    mixed_reused: u64,
    mixed_reused_bytes: u64,
    mixed_coverage_misses: u64,
    mixed_complement_reused: u64,
    mixed_copied_rejections: u64,
    fixed: fixed::Counters,
}

struct Outcome {
    binding: (u64, u64, u64),
    coverage: inputs::Coverage,
    reused: bool,
}

struct Admitted {
    binding: (u64, u64, u64),
    span: Span,
    logical: u64,
    mapping: u64,
    revision: Revision,
    copied_version: u64,
    copy: InputCopy,
    recorded: vk::Recorded,
    command: Command,
    inputs: inputs::Inputs,
    source: Option<sources::SourceReceipt>,
}

struct Reused {
    binding: (u64, u64, u64),
    across_body: bool,
    changed_layout: bool,
    mixed: bool,
    changed_complement: bool,
}

enum Reuse {
    Ready(Reused),
    Miss,
    MissingBaseline,
    ReclaimedBaseline,
    MissingNativeCoverage,
    CopiedSourceChanged,
}

impl Admission {
    fn begin(&mut self, executor: &Executor, runtime: &Runtime) -> Result<(), Error> {
        let body = executor.gpu.recorded();
        if self.command != executor.command_cursor
            || !body.zip(self.body).is_some_and(|(a, b)| a.same_body(b))
        {
            let (cut, declarations) = runtime.queued_buffer_cut()?;
            let same_cut = cut
                .as_ref()
                .zip(self.cut.as_ref())
                .is_some_and(|(a, b)| a.same(b));
            if !same_cut {
                self.ranges.clear();
                self.direct.clear();
                self.declarations = declarations;
            }
            self.cut = cut;
            self.body = body;
            self.command = executor.command_cursor;
            self.operation_ranges.clear();
        }
        Ok(())
    }

    fn reused(&mut self, key: Span, alias: bool, across_commands: bool, result: &Reused) {
        if !self.operation_ranges.contains(&key) {
            self.operation_ranges.push(key);
        }
        self.reused += 1;
        self.reused_aliases += u64::from(alias);
        self.reused_commands += u64::from(across_commands);
        self.reused_bodies += u64::from(result.across_body);
        self.reused_layouts += u64::from(result.changed_layout);
        self.reused_layouts_only += u64::from(result.changed_layout && !result.across_body);
        if result.mixed {
            self.mixed_reused += 1;
            self.mixed_complement_reused += u64::from(result.changed_complement);
            self.mixed_reused_bytes = self.mixed_reused_bytes.saturating_add(result.binding.2);
            if self.mixed_reused.is_power_of_two() {
                eprintln!(
                    "nvn: mixed queued input admission reused={} request_bytes={} retained={} cached_entries={} native_coverage_misses={} complement_changed_reused={} copied_source_rejections={}; complete original coverage, unchanged copied sources and queued layout/copy lineage, current native-complement coverage, exact copied-subrange protection, no source payload retention",
                    self.mixed_reused,
                    self.mixed_reused_bytes,
                    self.mixed_retained,
                    self.ranges.len(),
                    self.mixed_coverage_misses,
                    self.mixed_complement_reused,
                    self.mixed_copied_rejections,
                );
            }
        }
        if self.reused.is_power_of_two() {
            eprintln!(
                "nvn: complete queued input admission reused={} across_aliases={} across_commands={} retained={} across_bodies={} changed_layout={} layout_only={} baseline_hole_fallbacks={} baseline_reclaim_fallbacks={}; exact queued source, copy and original G lineage, current consumer protection, dependencies and fault guards retained",
                self.reused,
                self.reused_aliases,
                self.reused_commands,
                self.ranges.len(),
                self.reused_bodies,
                self.reused_layouts,
                self.reused_layouts_only,
                self.baseline_holes,
                self.baseline_reclaims,
            );
        }
    }

    fn try_reuse(
        &mut self,
        executor: &mut Executor,
        runtime: &Runtime,
        key: Span,
        logical: u64,
        delta: u64,
        size: u64,
    ) -> Result<Option<Outcome>, Error> {
        let Some(previous) = self.ranges.get_mut(&key) else {
            return Ok(None);
        };
        match previous.reuse(executor, runtime, delta, size, &mut self.sources)? {
            Reuse::Ready(result) => {
                let across_commands = Some(previous.command) != executor.command_cursor;
                let coverage = previous.inputs.coverage();
                let alias = previous.logical.checked_add(delta) != Some(logical);
                self.reused(key, alias, across_commands, &result);
                self.body = executor.gpu.recorded();
                Ok(Some(Outcome {
                    binding: result.binding,
                    coverage,
                    reused: true,
                }))
            }
            Reuse::MissingBaseline => {
                self.baseline_holes += 1;
                Ok(None)
            }
            Reuse::ReclaimedBaseline => {
                self.baseline_reclaims += 1;
                Ok(None)
            }
            Reuse::MissingNativeCoverage => {
                self.mixed_coverage_misses += 1;
                Ok(None)
            }
            Reuse::CopiedSourceChanged => {
                self.mixed_copied_rejections += 1;
                Ok(None)
            }
            Reuse::Miss => Ok(None),
        }
    }

    pub(in crate::native::replay) fn range(
        &mut self,
        executor: &mut Executor,
        runtime: &Runtime,
        range: Range,
        transients: &mut Vec<u64>,
        readonly: Option<&ReadOnlyInputs>,
    ) -> Result<(u64, u64, u64), Error> {
        self.range_prepared(
            executor,
            runtime,
            range,
            transients,
            None,
            readonly,
            InputKind::Constant,
        )
    }

    pub(super) fn range_prepared(
        &mut self,
        executor: &mut Executor,
        runtime: &Runtime,
        range: Range,
        transients: &mut Vec<u64>,
        mapped: Option<(u64, crate::native::virtual_pool::Span)>,
        readonly: Option<&ReadOnlyInputs>,
        kind: InputKind,
    ) -> Result<(u64, u64, u64), Error> {
        self.range_inner(
            executor, runtime, range, transients, mapped, readonly, kind, None,
        )
        .map(|outcome| outcome.binding)
    }

    fn range_inner(
        &mut self,
        executor: &mut Executor,
        runtime: &Runtime,
        range: Range,
        transients: &mut Vec<u64>,
        mapped: Option<(u64, Span)>,
        readonly: Option<&ReadOnlyInputs>,
        kind: InputKind,
        original_on_remap: Option<Range>,
    ) -> Result<Outcome, Error> {
        let mut timing = super::super::phase_profile::Span::begin(
            "native-input-admission",
            "lookup-reuse-gates",
        );
        if range.address == 0 || range.size == 0 || executor.command_cursor.is_none() {
            timing.advance("fresh-range");
            return executor
                .range_with_queued_inputs(runtime, original_on_remap.unwrap_or(range), transients)
                .map(|binding| Outcome {
                    binding,
                    coverage: inputs::Coverage::Unproven,
                    reused: false,
                });
        }
        self.begin(executor, runtime)?;
        let catalog = runtime.pool_catalog()?;
        let mapping = catalog.mapping_generation();
        if let Some(original) = original_on_remap
            && mapped.is_some_and(|(generation, _)| generation != mapping)
        {
            // A changed mapping invalidates an unsized tail or a checked
            // compiler prefix. Re-admit the original declaration in full.
            drop(catalog);
            return executor
                .range_with_queued_inputs(runtime, original, transients)
                .map(|binding| Outcome {
                    binding,
                    coverage: inputs::Coverage::Unproven,
                    reused: false,
                });
        }
        let prepared = mapped.filter(|(generation, _)| *generation == mapping);
        let span = match prepared {
            Some((_, span)) => span,
            None => match executor
                .declared_buffer_span(mapping, range)
                .or_else(|| self.declarations.as_ref()?.span(mapping, range))
            {
                Some(span) => span,
                None => self.live_geometry.resolve(&catalog, range)?,
            },
        };
        drop(catalog);
        if prepared.is_some() {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("nvn: coalesced mapping witness consumed directly by storage; live counter/image/alias and selected physical-consumer checks retained"));
        }
        if let Some(readonly) = readonly
            && let Some(binding) = self.direct.reuse(
                executor,
                runtime,
                span,
                readonly,
                kind,
                transients,
                &mut self.sources,
            )?
        {
            timing.resource(binding.0, binding.2);
            return Ok(Outcome {
                binding,
                coverage: inputs::Coverage::Cpu,
                reused: true,
            });
        }
        if let Some(outcome) =
            self.try_reuse(executor, runtime, span, range.address, 0, range.size)?
        {
            timing.resource(outcome.binding.0, outcome.binding.2);
            return Ok(outcome);
        }
        self.ranges.remove(&span);
        // Exact physical aliases share the same receipt. For a subwindow,
        // retain and revalidate the whole original witness and affine offset.
        // Only scan the small set of receipts touched by this operation.
        for index in 0..self.operation_ranges.len() {
            let original = self.operation_ranges[index];
            let Some(delta) = geometry::subwindow(original, span) else {
                continue;
            };
            if let Some(outcome) = self.try_reuse(
                executor,
                runtime,
                original,
                range.address,
                delta,
                range.size,
            )? {
                timing.resource(outcome.binding.0, outcome.binding.2);
                return Ok(outcome);
            }
        }
        timing.advance("fresh-range");
        let source = executor.range_source_span(runtime, span)?;
        // Preserve ordinary pool admission order when no immutable consumer is
        // possible. Readonly selection may defer only its unused physical tail.
        let (binding, source) = if readonly.is_some() {
            (source.binding(), Some(source))
        } else {
            (source.pool(executor, runtime)?, None)
        };
        timing.resource(binding.0, binding.2);
        timing.advance("queued-plan");
        // Use the ACTUAL admitted plan once. Reconstructing raw packet parts
        // before/after this plan repeats its mapping, index and fragment walks.
        let revision = runtime.queued_input_range_revision(span)?;
        // Source admission already resolved the exact logical start and run.
        // Reuse its geometry only while that catalogue generation survives;
        // source selection remains fresh after the ordinary dependency gates.
        let plan = executor.queued_input_plan_prepared(runtime, range, Some((mapping, span)))?;
        if let Some(readonly) = readonly
            && let Some(direct) =
                readonly.binding(executor, runtime, kind, binding, &plan, transients)?
        {
            // Retain only this complete CPU selector. No pool copy occurred:
            // neither seed metadata nor a retained pool admission may claim it.
            if self
                .cut
                .as_ref()
                .is_some_and(|cut| cut.alive() && revision.is_some_and(|r| cut.key() == (r.0, r.1)))
            {
                self.direct
                    .retain(runtime, span, mapping, revision, &plan)?;
            }
            if let Some(source) = source {
                source.replaced_by_immutable();
            }
            return Ok(Outcome {
                binding: direct,
                coverage: inputs::Coverage::Cpu,
                reused: false,
            });
        }
        // Plan selection cannot record pool work. On every fallback, install
        // current pool protection and residency BEFORE any queued input copy.
        let binding = match source {
            Some(source) => source.pool(executor, runtime)?,
            None => binding,
        };
        let complete = plan.gpu_fully_owned();
        let queued = plan.copies;
        let inputs = inputs::Inputs::admitted(&queued, range.size, complete);
        timing.advance("seeding");
        let binding = executor.seed_pool_inputs(runtime, binding, queued, transients)?;
        let outcome = Outcome {
            binding,
            coverage: inputs
                .as_ref()
                .map_or(inputs::Coverage::Unproven, inputs::Inputs::coverage),
            reused: false,
        };
        timing.advance("retain-proof");
        // Missing native coverage cannot become a retained source proof.
        if mapping != runtime.pool_catalog()?.mapping_generation() {
            return Ok(outcome);
        }
        let Some(inputs) = inputs else {
            return Ok(outcome);
        };
        let Some(revision) = revision else {
            return Ok(outcome);
        };
        let Some(recorded) = executor.gpu.recorded() else {
            return Ok(outcome);
        };
        let pool = executor
            .pools
            .by_id(binding.0)
            .ok_or(Error::Object(binding.0))?;
        let copy = pool.shadow.input_copy_receipt(binding.1, binding.2)?;
        let Some((current_revision, copied_version)) = inputs.observe(runtime, span, None)? else {
            return Ok(outcome);
        };
        if !inputs.same_source(revision, current_revision) {
            return Ok(outcome);
        }
        // Keep bounded metadata without capture payloads. CPU-acquire/packet
        // cuts retire the set. Capture the copied-source maximum only after
        // this whole original observation still matches; never renew a rejected
        // plan. Cross-body consumers also prove original G survived reclaim.
        if self.ranges.len() >= LIMIT {
            self.ranges.clear();
            self.operation_ranges.clear();
        }
        self.mixed_retained += u64::from(inputs.mixed());
        self.ranges.insert(
            span,
            Admitted {
                binding,
                span,
                logical: range.address,
                mapping,
                revision: current_revision,
                copied_version,
                copy,
                recorded,
                command: executor.command_cursor.ok_or(Error::Argument)?,
                inputs,
                source: None,
            },
        );
        self.body = Some(recorded);
        if !self.operation_ranges.contains(&span) {
            self.operation_ranges.push(span);
        }
        Ok(outcome)
    }
}
