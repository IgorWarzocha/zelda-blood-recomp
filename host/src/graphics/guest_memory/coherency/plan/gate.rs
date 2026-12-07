//! Conditional admission consumes the original ordered selection, never a
//! catalogue-wide readiness guess or a second read of its selector words.
use super::inputs::{InputFailure, IssueInputs, OperationInput};
use super::preservation::Protection;
use super::*;
use residency::{AliasPrefix, Choices, LinkImages, LinkImagesCache};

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

/// Owned by one Ready interval under the SDK owner. Its logical count does not
/// include physical seed copies, so predicate cursors keep original indices.
#[derive(Default)]
pub(in crate::graphics) struct IssuePreparation {
    pub(super) inputs: IssueInputs,
    pub(super) aliases: Option<AliasPrefix>,
    pub(super) workers: Option<Arc<nvn::RecordingPool>>,
    pub(super) observation: memory::CpuWriteObservation,
    pub(super) leading_seeds: Vec<(nvn::PhysicalSlice, nvn::PhysicalSlice)>,
    pub(super) link_cache: LinkImagesCache,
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
        let next = Self {
            workers: self.workers.clone(),
            link_cache: std::mem::take(&mut self.link_cache),
            ..Self::default()
        };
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

pub(in crate::graphics) struct ReusedSkipPlan(Arc<Plan>);

impl ReusedSkipPlan {
    pub(in crate::graphics) fn attach(&self, program: &nvn::Program) {
        let _ = program.set_client_plan(self.0.clone());
    }
}

impl Resources {
    /// Returns `Some(plan)` iff a CPU-decided skip mask can safely reuse the
    /// original `Program`'s `Plan` without emitting phantom UFFD guards or false
    /// `OwnerPlane::Image` claims for skipped writers.
    pub(in crate::graphics) fn try_reuse_cpu_skip_plan(
        &mut self,
        device: &nvn::Device,
        program: &nvn::Program,
        projected: Option<&IssuePlan>,
        skips: &[Range<usize>],
    ) -> Result<Option<ReusedSkipPlan>, BootFault> {
        let geometry = program.cpu_inputs(device).map_err(fault)?;
        let plan = self.select_issue_plan(program, geometry, projected)?;
        if !plan.images.is_empty() {
            return Ok(None);
        }
        if !plan.buffers.writes.is_empty() && plan.aliases.cpu_skips_have_raw_writes(skips) {
            return Ok(None);
        }
        if !plan.image_raw_writes.is_empty()
            && !plan.aliases.cpu_skips_covered_by_live_writers(skips)
        {
            return Ok(None);
        }
        Ok(Some(ReusedSkipPlan(plan)))
    }

    /// Derive a `Plan` for `filtered = original.without_cpu_skips(device, skips)`
    /// by filtering `original`'s already-built `Plan` in O(N_points), preserving
    /// every retained `AliasPoint`'s raw footprint, materials, `WriterProof`, and
    /// worker-built `Preselected` without running `AliasPoints::finalize`.
    pub(in crate::graphics) fn derive_cpu_skip_plan(
        &mut self,
        device: &nvn::Device,
        original: &nvn::Program,
        projected: Option<&IssuePlan>,
        filtered: &nvn::Program,
        skips: &[Range<usize>],
    ) -> Result<(), BootFault> {
        if filtered.client_plan::<Plan>().is_some() || skips.is_empty() {
            return Ok(());
        }
        let revision = self.pools.descriptor_map_revision();
        let original_plan = projected
            .and_then(|proof| proof.borrow(&self.pools, &self.images, original))
            .or_else(|| {
                original
                    .client_plan::<Plan>()
                    .filter(|plan| plan.requalify(revision, &self.images).is_some())
            })
            .or_else(|| {
                let key = original.source_lifetime_key().0;
                self.coherence
                    .plans
                    .entries
                    .get(&key)
                    .filter(|plan| plan.requalify(revision, &self.images).is_some())
                    .cloned()
            });
        let Some(original_plan) = original_plan else {
            return Ok(());
        };
        let inputs = filtered.cpu_inputs(device).map_err(fault)?;
        let (_, lifetime) = filtered.source_lifetime_key();
        let Some(derived) = Plan::derive_cpu_skips(
            &original_plan,
            self.pools.geometry(),
            &self.images,
            original,
            filtered,
            inputs,
            lifetime,
            skips,
        )?
        else {
            return Ok(());
        };
        let _ = filtered.set_client_plan(derived);
        Ok(())
    }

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
        if preparation.aliases.is_none() {
            self.drain_pending_alias_retires();
        }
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
        self.aliases.sync_pools(&self.pools);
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
        let mut link_images =
            LinkImages::with_cache(&self.images, &self.pools, &mut preparation.link_cache);
        let chosen = preparation
            .aliases
            .get_or_insert_with(|| self.aliases.prefix(preparation.workers.clone()))
            .select_ready(
                &self.aliases,
                device,
                program,
                input.0.aliases(),
                &mut link_images,
                &mut capture_loan,
            );
        let chosen = chosen.map_err(|_| "selected-material")??;
        if chosen.uses_cpu_images(input.0.aliases()) {
            // A required CPU snapshot may fault. Keep that fault with the
            // original CPU condition, not an optional body that might skip.
            return Err("selected-cpu-image");
        }
        let draw = source.select_deferred(chosen.launches())?;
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
            let can_hoist = preparation.prepared == 0
                && preparation.aliases.as_ref().is_none_or(|a| !a.has_waits())
                && input.seeds().iter().all(|s| {
                    !self.aliases.may_have_image(&s.range)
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
        self.aliases.sync_pools(&self.pools);
        let mut link_images =
            LinkImages::with_cache(&self.images, &self.pools, &mut preparation.link_cache);
        let (_, report_demands) = input.alias_input();
        let space = loan.owner();
        aliases.append_plan(
            &mut self.aliases,
            device,
            program,
            input.aliases(),
            &mut link_images,
            &mut loan,
            chosen,
            report_demands,
            preparation.inputs.image_capture(
                &self.coherence.authority,
                space,
                &mut preparation.observation,
            ),
        )?;
        preparation.inputs.admit_body(input);
        Ok(())
    }
}
