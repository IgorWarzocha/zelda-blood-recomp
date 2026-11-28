//! Conditional admission consumes the original ordered selection, never a
//! catalogue-wide readiness guess or a second read of its selector words.
use super::inputs::{InputFailure, IssueInputs, OperationInput};
use super::preservation::Protection;
use super::*;
use residency::{AliasPrefix, Choices, LinkImages};

mod resident {
    //! Qualify the original compare operands without a seed or alias bridge.
    use super::{DeviceWords, GateCandidate, IssuePreparation, Resources};

    pub(in crate::graphics) struct ResidentCompare {
        pub(in crate::graphics::guest_memory::coherency::plan) traced_reads: Option<(usize, usize)>,
    }

    impl Resources {
        /// Lend one authority view to the compares of this admitted body. No
        /// guest values are observed here. Each compare still qualifies its own
        /// exact operands and executes at its original position.
        pub(in crate::graphics) fn resident_predicates<'a>(
            &'a self,
            preparation: &'a IssuePreparation,
            candidate: &GateCandidate,
        ) -> impl FnMut(DeviceWords) -> Option<ResidentCompare> + use<'a> {
            let split = candidate.inputs.extra.is_some();
            let tracing = platform::frame_trace::event_enabled("nvn_input_bytes");
            let mut authority = None;
            move |words| {
                // A preservation copy after the compare requires a physical boundary.
                if split {
                    return None;
                }
                let state = authority
                    .get_or_insert_with(|| self.coherence.authority.lock().ok())
                    .as_deref()?;
                let mut traced_reads = tracing.then_some((0, 0));
                for word in words.reads() {
                    let pending = preparation.inputs.resident_predicate_word(state, word)?;
                    if self.aliases.gated_preservation_has_image(
                        preparation.aliases.as_ref(),
                        word.physical..word.physical + 8,
                    ) {
                        return None;
                    }
                    if let Some((prefix, accepted)) = &mut traced_reads {
                        *prefix += usize::from(pending);
                        *accepted += usize::from(!pending);
                    }
                }
                Some(ResidentCompare { traced_reads })
            }
        }
    }
}
pub(in crate::graphics) use resident::ResidentCompare;

/// Flat, L1-hot coalesced set of physical byte ranges touched in the current chunk.
#[derive(Default)]
pub(super) struct TouchedRanges {
    min: u64,
    max: u64,
    ranges: Vec<Range<u64>>,
}

impl TouchedRanges {
    pub(super) fn clear(&mut self) {
        self.min = 0;
        self.max = 0;
        self.ranges.clear();
    }

    #[inline]
    pub(super) fn any_overlap(&self, range: &Range<u64>) -> bool {
        if range.is_empty()
            || self.ranges.is_empty()
            || range.end <= self.min
            || range.start >= self.max
        {
            return false;
        }
        let idx = self.ranges.partition_point(|r| r.end <= range.start);
        self.ranges.get(idx).is_some_and(|r| r.start < range.end)
    }

    pub(super) fn insert(&mut self, range: Range<u64>) {
        if range.is_empty() {
            return;
        }
        if self.ranges.is_empty() {
            self.min = range.start;
            self.max = range.end;
            self.ranges.push(range);
            return;
        }
        if range.start < self.min {
            self.min = range.start;
        }
        if range.end > self.max {
            self.max = range.end;
        }
        let idx = self.ranges.partition_point(|r| r.end < range.start);
        if let Some(slot) = self.ranges.get_mut(idx)
            && range.end >= slot.start
        {
            if range.start >= slot.start && range.end <= slot.end {
                return;
            }
            slot.start = slot.start.min(range.start);
            slot.end = slot.end.max(range.end);
            let mut end = idx + 1;
            while end < self.ranges.len() && self.ranges[end].start <= self.ranges[idx].end {
                self.ranges[idx].end = self.ranges[idx].end.max(self.ranges[end].end);
                end += 1;
            }
            if end > idx + 1 {
                self.ranges.drain(idx + 1..end);
            }
        } else {
            self.ranges.insert(idx, range);
        }
    }
}

/// Owned by one Ready interval under the SDK owner. Its logical count does not
/// include physical seed copies, so predicate cursors keep original indices.
#[derive(Default)]
pub(in crate::graphics) struct IssuePreparation {
    pub(super) inputs: IssueInputs,
    pub(super) aliases: Option<AliasPrefix>,
    pub(super) workers: Option<Arc<nvn::RecordingPool>>,
    pub(super) observation: memory::CpuWriteObservation,
    pub(super) leading_seeds: Vec<(nvn::PhysicalSlice, nvn::PhysicalSlice)>,
    pub(super) chunk_touched: TouchedRanges,
    pub(super) prepared: usize,
}

impl IssuePreparation {
    pub(in crate::graphics) fn recording(workers: Option<Arc<nvn::RecordingPool>>) -> Self {
        Self {
            workers,
            ..Self::default()
        }
    }

    pub(in crate::graphics) fn take(&mut self) -> Self {
        let next = Self::recording(self.workers.clone());
        std::mem::replace(self, next)
    }

    pub(in crate::graphics) fn is_empty(&self) -> bool {
        self.leading_seeds.is_empty()
            && self
                .aliases
                .as_ref()
                .is_none_or(|prefix| prefix.programs() == 0)
    }

    pub(in crate::graphics) fn changes_event(&self, address: u64) -> bool {
        self.aliases
            .as_ref()
            .is_some_and(|prefix| prefix.changes_event(address))
    }

    pub(in crate::graphics) fn pending_event_value(&self, address: u64) -> Option<u32> {
        self.aliases.as_ref()?.pending_event_value(address)
    }

    pub(in crate::graphics) fn wait_before_suffix(&mut self, producer: nvn::Submission) {
        debug_assert!(!self.is_empty());
        self.aliases.as_mut().unwrap().wait_before_suffix(producer);
    }
}

struct GateInputs {
    input: SeedAdmitted,
    chosen: Choices,
    protection: Option<Protection>,
    extra: Option<(seed::Seed, nvn::Program)>,
    predecessors: usize,
}

// A seed-only acceptance can outlive an optional-body decline; the body must
// not reenter that boundary after material selection.
struct SeedAdmitted(OperationInput);

pub(in crate::graphics) struct GateCandidate {
    draw: nvn::PredicateDraw,
    inputs: GateInputs,
}

pub(in crate::graphics) struct BoundGate {
    body: nvn::Program,
    compares: Vec<nvn::Program>,
    residents: Vec<ResidentCompare>,
    inputs: GateInputs,
}

impl GateCandidate {
    pub(in crate::graphics) fn bind(
        self,
        device: &mut nvn::Device,
        operands: [nvn::PredicateOperand; 2],
        not_equal: bool,
        address: u64,
        resident: Option<ResidentCompare>,
        lineage: impl FnOnce() -> nvn::PredicateLineage,
    ) -> Result<BoundGate, nvn::Error> {
        let (body, compare) = device.predicate_program(
            self.draw,
            operands,
            not_equal,
            address,
            resident.is_some(),
            lineage,
        )?;
        Ok(BoundGate {
            body,
            compares: compare.into_iter().collect(),
            residents: resident.into_iter().collect(),
            inputs: self.inputs,
        })
    }

    pub(in crate::graphics) fn bind_batch(
        self,
        device: &mut nvn::Device,
        entries: Vec<(Range<usize>, nvn::OpPredicate)>,
        residents: Vec<ResidentCompare>,
        lineage: impl FnMut(u64) -> nvn::PredicateLineage,
    ) -> Result<BoundGate, nvn::Error> {
        let (body, compares) = device.predicate_program_batch(self.draw, entries, lineage)?;
        Ok(BoundGate {
            body,
            compares,
            residents,
            inputs: self.inputs,
        })
    }
}

impl Resources {
    pub(in crate::graphics) fn qualify_gpu_gated_draw(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        source: nvn::PredicateSource,
        preparation: &mut IssuePreparation,
        projected: Option<&IssuePlan>,
    ) -> Result<GateCandidate, &'static str> {
        self.qualify_gpu_gated_inner(device, space, source, preparation, projected, true)
    }

    pub(in crate::graphics) fn qualify_gpu_gated_batch(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        source: nvn::PredicateSource,
        preparation: &mut IssuePreparation,
        projected: Option<&IssuePlan>,
    ) -> Result<GateCandidate, &'static str> {
        self.qualify_gpu_gated_inner(device, space, source, preparation, projected, false)
    }

    fn qualify_gpu_gated_inner(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        source: nvn::PredicateSource,
        preparation: &mut IssuePreparation,
        projected: Option<&IssuePlan>,
        preserve_raw: bool,
    ) -> Result<GateCandidate, &'static str> {
        let _trace = platform::frame_trace::Span::begin(
            "nvn_issue",
            format_args!("conditional_admission=1"),
        );
        let program = source.program();
        if self.has_pending_image_import(program) {
            if !preparation.is_empty() {
                return Err("guarded-image-import");
            }
            preparation.aliases = None;
            self.import_guarded_images(device, program.texture_import_candidates())
                .map_err(|_| "guarded-image-import")?;
            preparation.observation = memory::CpuWriteObservation::default();
        }
        let plan = self
            .select_issue_plan(program, source.cpu_inputs(), projected)
            .map_err(|_| "cpu-input-capture")?;
        if !plan.images.is_empty() {
            return Err("converted-cpu-write");
        }
        let aliases = preparation
            .aliases
            .get_or_insert_with(|| self.aliases.prefix(preparation.workers.clone()));
        if !aliases.preserves_gated_writes(&self.aliases, &plan.aliases) {
            return Err("image-authority");
        }
        let (input, mut capture_loan, preserved) = match self.capture_planned_input(
            device,
            space,
            program,
            &preparation.inputs,
            plan.clone(),
            Some((aliases, preserve_raw)),
            Some(&mut preparation.observation),
        ) {
            Ok((input, loan, Some(preserved))) => (input, loan, preserved),
            Ok(_) => unreachable!("gated input carries its preservation decision"),
            Err(InputFailure::Capture(_)) => return Err("cpu-input-capture"),
            Err(InputFailure::Preservation(reason)) => return Err(reason),
        };
        // Current CPU holes are independently valid byte uploads. Their copies
        // precede this exact selection and can survive a cold-body fallback.
        // No body writer/guard authority is admitted by this seed-only step.
        let input = self
            .append_issue_seed(device, preparation, input)
            .map_err(|_| "cpu-input-seed")?;
        let chosen = preparation
            .aliases
            .get_or_insert_with(|| self.aliases.prefix(preparation.workers.clone()))
            .select_ready(
                &self.aliases,
                device,
                program,
                input.0.aliases(),
                &mut LinkImages::new(&self.images, &self.pools),
                &mut capture_loan,
            );
        let mut chosen = chosen.map_err(|_| "selected-material")??;
        let draw = source.select(chosen.take_launches())?;
        Ok(GateCandidate {
            draw,
            inputs: GateInputs {
                input,
                chosen,
                protection: preserved.protection,
                extra: preserved.extra,
                predecessors: preserved.predecessors,
            },
        })
    }

    pub(in crate::graphics) fn accept_gpu_gated_draw(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        preparation: &mut IssuePreparation,
        bound: BoundGate,
    ) -> Result<nvn::Program, BootFault> {
        let BoundGate {
            body,
            compares,
            residents,
            inputs,
        } = bound;
        let _trace = platform::frame_trace::Span::begin(
            "nvn_issue",
            format_args!(
                "conditional_accept=1 compare_inline={}",
                u8::from(compares.is_empty()),
            ),
        );
        for comparison in compares {
            let (input, loan) = self.capture_issue_input(
                device,
                space,
                &comparison,
                &preparation.inputs,
                Some(&mut preparation.observation),
            )?;
            self.append_issue_input(device, loan, preparation, &comparison, input)?;
        }
        let extra = inputs.extra.map(|(seed, program)| {
            for s in &seed.physical {
                preparation.chunk_touched.insert(s.range.clone());
            }
            preparation.aliases.as_mut().unwrap().push_seed(
                &mut self.aliases,
                program,
                &seed.physical,
            );
            seed
        });
        if !inputs.input.0.matches(&body) {
            return Err(fault("ordered body changed original programme"));
        }
        self.append_issue_body(
            device,
            WordLoan::new(Some(space), None),
            preparation,
            &body,
            inputs.input,
            Some(inputs.chosen),
        )?;
        for proof in residents {
            preparation.inputs.admit_inline_compare(proof);
        }
        preparation
            .inputs
            .admit_preservation(inputs.protection, extra, inputs.predecessors);
        preparation.prepared += 1;
        Ok(body)
    }

    fn append_issue_seed(
        &mut self,
        device: &nvn::Device,
        preparation: &mut IssuePreparation,
        mut input: OperationInput,
    ) -> Result<SeedAdmitted, BootFault> {
        if input.has_seed() {
            let can_hoist = preparation.aliases.as_ref().is_none_or(|a| !a.has_waits())
                && input.seeds().iter().all(|s| {
                    !preparation.chunk_touched.any_overlap(&s.range)
                        && !self.aliases.may_have_image(&s.range)
                        && preparation
                            .aliases
                            .as_ref()
                            .is_none_or(|a| !a.pending_may_have_image(&s.range))
                        && !self
                            .aliases
                            .replicas_overlap(preparation.aliases.as_ref(), &s.range)
                });
            let aliases = preparation
                .aliases
                .get_or_insert_with(|| self.aliases.prefix(preparation.workers.clone()));
            for s in input.seeds() {
                preparation.chunk_touched.insert(s.range.clone());
            }
            if can_hoist {
                if let Some(ranges) = input.take_seed_ranges() {
                    preparation.leading_seeds.extend(ranges);
                }
                aliases.seed(&mut self.aliases, input.seeds());
            } else if let Some(seed) = input.record_seed(device)? {
                aliases.push_seed(&mut self.aliases, seed, input.seeds());
            }
        }
        preparation.inputs.admit_seed(&mut input);
        Ok(SeedAdmitted(input))
    }

    pub(super) fn append_issue_input(
        &mut self,
        device: &mut nvn::Device,
        loan: WordLoan<'_>,
        preparation: &mut IssuePreparation,
        program: &nvn::Program,
        input: OperationInput,
    ) -> Result<(), BootFault> {
        if !input.matches(program) {
            return Err(fault("ordered input changed original programme"));
        }
        let input = self.append_issue_seed(device, preparation, input)?;
        self.append_issue_body(device, loan, preparation, program, input, None)
    }

    fn append_issue_body(
        &mut self,
        device: &mut nvn::Device,
        mut loan: WordLoan<'_>,
        preparation: &mut IssuePreparation,
        program: &nvn::Program,
        SeedAdmitted(mut input): SeedAdmitted,
        chosen: Option<Choices>,
    ) -> Result<(), BootFault> {
        let aliases = preparation
            .aliases
            .get_or_insert_with(|| self.aliases.prefix(preparation.workers.clone()));
        let _trace =
            platform::frame_trace::Span::begin("nvn_issue_aliases", format_args!("programs=1"));
        for (pool, range) in &input.plan.buffers.reads {
            if let Some(phys) = pool.cpu_physical_range(range) {
                preparation.chunk_touched.insert(phys);
            }
        }
        for write in input.plan.buffers.writes.iter() {
            if let Some(phys) = write.pool.cpu_physical_range(&write.range) {
                preparation.chunk_touched.insert(phys);
            }
        }
        for range in program.predicate_read_ranges() {
            preparation.chunk_touched.insert(range);
        }
        let (points, report_demands) = input.alias_input();
        aliases.append(
            &mut self.aliases,
            device,
            program,
            points,
            &mut LinkImages::new(&self.images, &self.pools),
            &mut loan,
            chosen,
            report_demands,
        )?;
        preparation.inputs.admit_body(input);
        Ok(())
    }
}
