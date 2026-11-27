//! Incremental source preparation and its single final guard/receipt transaction.
use super::gate::IssuePreparation;
use super::*;

impl Resources {
    /// Extend only new logical work. False names a guarded image import that
    /// requires the retained prefix to be submitted before its separate transfer.
    pub(in crate::graphics) fn prepare_issue_prefix(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        logical: &[nvn::Program],
        preparation: &mut IssuePreparation,
        wait_pending: bool,
    ) -> Result<bool, BootFault> {
        if preparation.prepared > logical.len() {
            return Err(fault(
                "ordered preparation outlived its original logical prefix",
            ));
        }
        let _trace = platform::frame_trace::Span::begin(
            "nvn_issue",
            format_args!("programs={}", logical.len() - preparation.prepared),
        );
        while let Some(program) = logical.get(preparation.prepared) {
            if self.has_pending_image_import(program) {
                if !preparation.is_empty() || wait_pending {
                    return Ok(false);
                }
                // An empty optional-selection cut has applied no effects.
                preparation.aliases = None;
                self.import_guarded_images(device, program.texture_import_candidates())?;
            }
            let (input, capture_loan) =
                self.capture_issue_input(device, space, program, &preparation.inputs)?;
            self.append_issue_input(device, capture_loan, preparation, program, input, None)?;
            preparation.prepared += 1;
        }
        Ok(true)
    }

    pub(in crate::graphics) fn submit_on(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        logical: &[nvn::Program],
    ) -> Result<nvn::Submission, BootFault> {
        self.submit_issue_on(device, space, logical, IssuePreparation::default(), None)
    }

    /// Accept all logical work, including any not yet prepared at a conditional
    /// cut. An image import submits only the retained earlier chunk, then resumes
    /// the suffix from its original index and returns the last actual receipt.
    pub(in crate::graphics) fn submit_issue_on(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        logical: &[nvn::Program],
        mut preparation: IssuePreparation,
        mut producer: Option<&nvn::Submission>,
    ) -> Result<nvn::Submission, BootFault> {
        while !self.prepare_issue_prefix(
            device,
            space,
            logical,
            &mut preparation,
            producer.is_some(),
        )? {
            let prior = producer.take();
            let receipt = if preparation.is_empty() {
                // A guarded image import is itself an ordered consumer.
                // It has its own path; complete the issue edge before it.
                device
                    .queue_wait(
                        prior.expect("guarded import with empty prefix requires a pending wait"),
                    )
                    .map_err(fault)?
            } else {
                self.submit_issue_chunk(device, space, &mut preparation, prior)?
            };
            platform::frame_trace::event(
                "nvn_issue_cut",
                format_args!(
                    "cause=guarded-image-import batch={} programs=0 reservation_ends=0 retained_prefixes=0 gpu_gates=0",
                    receipt.value(),
                ),
            );
        }
        self.submit_prepared_issue(device, space, preparation, producer)
    }

    /// The original Prefix has already produced all its inputs and closed
    /// native groups. Do not prepare it again at an early physical supply cut.
    pub(in crate::graphics) fn submit_prepared_issue(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        mut preparation: IssuePreparation,
        producer: Option<&nvn::Submission>,
    ) -> Result<nvn::Submission, BootFault> {
        self.submit_issue_chunk(device, space, &mut preparation, producer)
    }

    fn submit_issue_chunk(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        preparation: &mut IssuePreparation,
        producer: Option<&nvn::Submission>,
    ) -> Result<nvn::Submission, BootFault> {
        let prefix = preparation
            .aliases
            .take()
            .unwrap_or_else(|| self.aliases.prefix(preparation.workers.clone()));
        let programs = prefix.programs();
        let inputs = std::mem::take(&mut preparation.inputs).seal();
        let aliases = {
            let _issue = platform::frame_trace::Span::begin(
                "nvn_issue",
                format_args!("link_programs={programs}"),
            );
            let _aliases = platform::frame_trace::Span::begin(
                "nvn_issue_aliases",
                format_args!("link_programs={programs}"),
            );
            prefix.finish(&self.aliases, device)?
        };
        // Preserve the native recording verdict ahead of guard geometry faults.
        self.submit_captured_on(device, space, inputs?, aliases, producer)
    }
}
