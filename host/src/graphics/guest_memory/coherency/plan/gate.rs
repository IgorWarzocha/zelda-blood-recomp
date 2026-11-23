//! Conditional admission consumes the original ordered selection, never a
//! catalogue-wide readiness guess or a second read of its selector words.
use super::inputs::{IssueInputs, OperationInput};
use super::*;
use residency::{AliasPrefix, Choices, LinkImages};

mod authority_trace;

/// Owned by one Ready interval under the SDK owner. Its logical count does not
/// include physical seed copies, so predicate cursors keep original indices.
#[derive(Default)]
pub(in crate::graphics) struct IssuePreparation {
    pub(super) inputs: IssueInputs,
    pub(super) aliases: Option<AliasPrefix>,
    pub(super) programs: Vec<nvn::Program>,
    pub(super) prepared: usize,
}

impl IssuePreparation {
    pub(in crate::graphics) fn is_empty(&self) -> bool {
        self.programs.is_empty()
    }
}

pub(in crate::graphics) struct GateInputs {
    input: OperationInput,
    chosen: Choices,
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
        let (mut input, mut capture_loan) = self
            .capture_issue_input(device, space, program, &preparation.inputs)
            .map_err(|_| "cpu-input-capture")?;
        let plan = &input.plan;
        // A skipped writer must preserve its original existing CPU authority.
        // Converted page publication remains a real conditional dependency.
        if !plan.images.is_empty() {
            return Err("converted-cpu-write");
        }
        if !plan.writes.is_empty()
            && !self.coherence.authority.lock().is_ok_and(|state| {
                plan.writes
                    .iter()
                    .all(|write| state.raw.covers(&write.range, &Backing(write.pool.clone())))
            })
        {
            if let Some(attempt) = authority_trace::begin() {
                // This candidate is already rejected. Release any existing
                // loan before taking SharedSpace then authority for diagnostics.
                drop(capture_loan);
                authority_trace::rejected(self, space, preparation, &input, program, attempt);
            }
            return Err("new-cpu-authority");
        }
        let aliases = preparation
            .aliases
            .get_or_insert_with(|| self.aliases.prefix());
        if !aliases.preserves_gated_writes(&self.aliases, input.aliases()) {
            return Err("image-authority");
        }
        // Current CPU holes are independently valid byte uploads. Their copies
        // precede this exact selection and can survive a cold-body fallback.
        // No body writer/guard authority is admitted by this seed-only step.
        self.append_issue_seed(device, preparation, &mut input)
            .map_err(|_| "cpu-input-seed")?;
        let chosen = preparation
            .aliases
            .get_or_insert_with(|| self.aliases.prefix())
            .select_ready(
                &self.aliases,
                program,
                input.aliases(),
                &mut LinkImages::new(&self.images, &self.pools),
                &mut capture_loan,
            );
        let chosen = chosen.map_err(|_| "selected-material")??;
        let draw = program.predicate_draw_selected(device, chosen.launches())?;
        Ok((draw, GateInputs { input, chosen }))
    }

    pub(in crate::graphics) fn accept_gpu_gated_draw(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        preparation: &mut IssuePreparation,
        programs: &[nvn::Program; 2],
        inputs: GateInputs,
    ) -> Result<(), BootFault> {
        let _trace =
            platform::frame_trace::Span::begin("nvn_issue", format_args!("conditional_accept=1"));
        // The comparison is real native work immediately before this one
        // original conditional body. Selected launch and input owners are moved,
        // not re-derived after that comparison changes the physical sequence.
        let (comparison, capture_loan) =
            self.capture_issue_input(device, space, &programs[0], &preparation.inputs)?;
        self.append_issue_input(
            device,
            capture_loan,
            preparation,
            &programs[0],
            comparison,
            None,
        )?;
        self.append_issue_input(
            device,
            WordLoan::new(Some(space), None),
            preparation,
            &programs[1],
            inputs.input,
            Some(inputs.chosen),
        )?;
        preparation.prepared += 2;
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
                .get_or_insert_with(|| self.aliases.prefix());
            aliases.push_seed(&mut self.aliases, &seed, input.seeds());
            preparation.programs.push(seed);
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
            .get_or_insert_with(|| self.aliases.prefix());
        let _trace =
            platform::frame_trace::Span::begin("nvn_issue_aliases", format_args!("programs=1"));
        aliases.append(
            &mut self.aliases,
            device,
            program,
            input.aliases(),
            &mut LinkImages::new(&self.images, &self.pools),
            &mut loan,
            chosen,
        )?;
        preparation
            .inputs
            .admit(input, program.predicates_image_writes());
        preparation.programs.push(program.clone());
        Ok(())
    }
}
