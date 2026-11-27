//! Conditional admission consumes the original ordered selection, never a
//! catalogue-wide readiness guess or a second read of its selector words.
use super::inputs::{IssueInputs, OperationInput};
use super::preservation::{Protection, Wanted};
use super::*;
use residency::{AliasPrefix, Choices, LinkImages};

mod authority_trace;

/// Owned by one Ready interval under the SDK owner. Its logical count does not
/// include physical seed copies, so predicate cursors keep original indices.
#[derive(Default)]
pub(in crate::graphics) struct IssuePreparation {
    pub(super) inputs: IssueInputs,
    pub(super) aliases: Option<AliasPrefix>,
    pub(super) workers: Option<Arc<nvn::RecordingPool>>,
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
        self.aliases
            .as_ref()
            .is_none_or(|prefix| prefix.programs() == 0)
    }

    pub(in crate::graphics) fn closed_ready(&self, original_programs: usize) -> usize {
        if self.prepared != original_programs {
            return 0;
        }
        self.aliases.as_ref().map_or(0, AliasPrefix::closed_ready)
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

pub(in crate::graphics) struct GateInputs {
    comparison: Option<nvn::Program>,
    input: OperationInput,
    chosen: Choices,
    protection: Option<Protection>,
    extra: Option<(seed::Seed, nvn::Program)>,
    predecessors: usize,
}

impl GateInputs {
    pub(in crate::graphics) fn retain_comparison(&mut self, program: nvn::Program) {
        self.comparison = Some(program);
    }
}

impl Resources {
    pub(in crate::graphics) fn qualify_gpu_gated_draw(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        program: &nvn::Program,
        preparation: &mut IssuePreparation,
    ) -> Result<(nvn::PredicateDraw, GateInputs), &'static str> {
        let _trace = platform::frame_trace::Span::begin(
            "nvn_issue",
            format_args!("conditional_admission=1"),
        );
        if self.has_pending_image_import(program) {
            return Err("guarded-image-import");
        }
        let plan = self
            .plan_issue_input(device, program, &preparation.inputs)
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
        let mut preserve = || {
            let wanted = Wanted::select(
                self,
                &plan,
                &preparation.inputs,
                preparation.aliases.as_ref(),
            )?;
            let mut memory = wanted
                .needs_cpu()
                .then(|| locked_space(space).map_err(|_| "preservation-memory"))
                .transpose()?;
            let (protection, extra) = if let Some(memory) = memory.as_deref_mut() {
                let protection =
                    wanted.reserve(&self.coherence.authority, memory, &preparation.inputs)?;
                let extra = wanted
                    .capture_unread(&mut self.coherence, device, space, memory, &plan)
                    .map_err(|_| "preservation-capture")?;
                (Some(protection), extra)
            } else {
                (None, None)
            };
            Ok((wanted, memory, protection, extra))
        };
        let (wanted, memory, protection, extra) = match preserve() {
            Ok(admitted) => admitted,
            Err(reason) => {
                if let Some(attempt) = authority_trace::begin() {
                    authority_trace::rejected(self, space, preparation, &plan, program, attempt);
                }
                return Err(reason);
            }
        };
        let (mut input, mut capture_loan) = self
            .capture_planned_input(device, space, program, &preparation.inputs, plan, memory)
            .map_err(|_| "cpu-input-capture")?;
        // Current CPU holes are independently valid byte uploads. Their copies
        // precede this exact selection and can survive a cold-body fallback.
        // No body writer/guard authority is admitted by this seed-only step.
        self.append_issue_seed(device, preparation, &mut input)
            .map_err(|_| "cpu-input-seed")?;
        let chosen = preparation
            .aliases
            .get_or_insert_with(|| self.aliases.prefix(preparation.workers.clone()))
            .select_ready(
                &self.aliases,
                program,
                input.aliases(),
                &mut LinkImages::new(&self.images, &self.pools),
                &mut capture_loan,
            );
        capture_loan.finish_operation();
        let chosen = chosen.map_err(|_| "selected-material")??;
        let draw = program.predicate_draw_selected(device, chosen.launches())?;
        Ok((
            draw,
            GateInputs {
                comparison: None,
                input,
                chosen,
                protection,
                extra,
                predecessors: wanted.predecessors(),
            },
        ))
    }

    /// Consume both eight-byte operands at the original compare cut. A complete
    /// raw source needs neither a CPU seed nor an image-to-raw bridge. A
    /// preservation copy after the compare still requires a physical boundary.
    pub(in crate::graphics) fn resident_predicate(
        &self,
        words: DeviceWords,
        preparation: &IssuePreparation,
        inputs: &GateInputs,
    ) -> bool {
        if inputs.extra.is_some() || input_trace::active() {
            return false;
        }
        let Ok(state) = self.coherence.authority.lock() else {
            return false;
        };
        words.reads().all(|word| {
            preparation.inputs.resident_predicate_word(&state, word)
                && !self.aliases.gated_preservation_has_image(
                    preparation.aliases.as_ref(),
                    word.physical..word.physical + 8,
                )
        })
    }

    pub(in crate::graphics) fn accept_gpu_gated_draw(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        preparation: &mut IssuePreparation,
        body: &nvn::Program,
        inputs: GateInputs,
    ) -> Result<(), BootFault> {
        let _trace = platform::frame_trace::Span::begin(
            "nvn_issue",
            format_args!(
                "conditional_accept=1 compare_inline={}",
                u8::from(inputs.comparison.is_none()),
            ),
        );
        if let Some(comparison) = inputs.comparison {
            let (input, loan) =
                self.capture_issue_input(device, space, &comparison, &preparation.inputs)?;
            self.append_issue_input(device, loan, preparation, &comparison, input, None)?;
        }
        let extra = inputs.extra.map(|(seed, program)| {
            preparation.aliases.as_mut().unwrap().push_seed(
                &mut self.aliases,
                program,
                &seed.physical,
            );
            seed
        });
        self.append_issue_input(
            device,
            WordLoan::new(Some(space), None),
            preparation,
            body,
            inputs.input,
            Some(inputs.chosen),
        )?;
        preparation
            .inputs
            .admit_preservation(inputs.protection, extra, inputs.predecessors);
        preparation.prepared += 1;
        Ok(())
    }

    pub(super) fn append_issue_seed(
        &mut self,
        device: &nvn::Device,
        preparation: &mut IssuePreparation,
        input: &mut OperationInput,
    ) -> Result<(), BootFault> {
        if let Some(seed) = input.record_seed(device)? {
            let aliases = preparation
                .aliases
                .get_or_insert_with(|| self.aliases.prefix(preparation.workers.clone()));
            aliases.push_seed(&mut self.aliases, seed, input.seeds());
        }
        preparation.inputs.admit_seed(input);
        Ok(())
    }

    pub(super) fn append_issue_input(
        &mut self,
        device: &mut nvn::Device,
        mut loan: WordLoan<'_>,
        preparation: &mut IssuePreparation,
        program: &nvn::Program,
        mut input: OperationInput,
        chosen: Option<Choices>,
    ) -> Result<(), BootFault> {
        if !input.matches(program) {
            return Err(fault("ordered input changed original programme"));
        }
        self.append_issue_seed(device, preparation, &mut input)?;
        let aliases = preparation
            .aliases
            .get_or_insert_with(|| self.aliases.prefix(preparation.workers.clone()));
        let _trace =
            platform::frame_trace::Span::begin("nvn_issue_aliases", format_args!("programs=1"));
        let (points, report_demands, image_trace) = input.alias_input();
        aliases.append(
            &mut self.aliases,
            device,
            program,
            points,
            &mut LinkImages::new(&self.images, &self.pools),
            &mut loan,
            chosen,
            report_demands,
            image_trace,
        )?;
        preparation
            .inputs
            .admit(input, program.predicates_image_writes());
        Ok(())
    }
}
