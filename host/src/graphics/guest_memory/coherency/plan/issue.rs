//! Incremental source preparation and exact guard/receipt transactions.
use super::gate::IssuePreparation;
use super::*;

pub(in crate::graphics) enum PreparedIssue {
    All,
    GuardedImage,
    Head { programs: usize, groups: usize },
}

impl Resources {
    /// Extend only new logical work. A ready head stops before any of the next
    /// original programme's inputs has been captured or its effects admitted.
    pub(in crate::graphics) fn prepare_issue_prefix(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        logical: &[nvn::Program],
        preparation: &mut IssuePreparation,
        wait_pending: bool,
        offer_head: bool,
    ) -> Result<PreparedIssue, BootFault> {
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
            if offer_head && preparation.prepared != 0 {
                let groups = preparation.sealable_head();
                if groups != 0 {
                    return Ok(PreparedIssue::Head {
                        programs: preparation.prepared,
                        groups,
                    });
                }
            }
            if self.has_pending_image_import(program) {
                if !preparation.is_empty() || wait_pending {
                    return Ok(PreparedIssue::GuardedImage);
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
        Ok(PreparedIssue::All)
    }

    pub(in crate::graphics) fn submit_on(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        logical: &[nvn::Program],
    ) -> Result<nvn::Submission, BootFault> {
        let mut preparation = IssuePreparation::default();
        if let PreparedIssue::GuardedImage =
            self.prepare_issue_prefix(device, space, logical, &mut preparation, false, false)?
        {
            self.submit_after_guarded_image(device, space, logical, preparation, None)
        } else {
            self.submit_prepared_issue(device, space, preparation, None)
        }
    }

    /// Consume an already discovered guarded image boundary, then resume the
    /// suffix at its original index. The guarded import itself is a consumer.
    pub(in crate::graphics) fn submit_after_guarded_image(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        logical: &[nvn::Program],
        mut preparation: IssuePreparation,
        mut producer: Option<&nvn::Submission>,
    ) -> Result<nvn::Submission, BootFault> {
        loop {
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
            if !matches!(
                self.prepare_issue_prefix(device, space, logical, &mut preparation, false, false)?,
                PreparedIssue::GuardedImage
            ) {
                return self.submit_prepared_issue(device, space, preparation, None);
            }
        }
    }

    /// All inputs have been admitted. Do not prepare them again at acceptance.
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
