//! Incremental source preparation and exact guard/receipt transactions.
use super::gate::IssuePreparation;
use super::*;

pub(in crate::graphics) enum PreparedIssue {
    All,
    GuardedImage,
}

impl Resources {
    /// Extend only new logical work. A guarded image import consumes the
    /// already admitted prefix before the original input cursor can advance.
    pub(in crate::graphics) fn prepare_issue_prefix(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        logical: &[nvn::Program],
        preparation: &mut IssuePreparation,
        wait_pending: bool,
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
        // Pre-project upcoming unprojected programs on worker threads while
        // `nvn-queue-owner` processes the current prefix.
        if logical.len() > preparation.prepared + 1
            && let Some(workers) = preparation.workers.as_ref()
        {
            preparation.plan_jobs.retain(|job| !job.ready());
            if preparation.plan_jobs.len() < 4 {
                let revision = self.pools.descriptor_map_revision();
                let unprojected: Vec<nvn::Program> = logical[preparation.prepared + 1..]
                    .iter()
                    .filter(|p| {
                        p.sealed_cpu_inputs().is_some()
                            && !p
                                .client_plan::<Plan>()
                                .is_some_and(|plan| plan.requalify(revision, &self.images).is_some())
                            && !self
                                .coherence
                                .plans
                                .entries
                                .get(&p.source_lifetime_key().0)
                                .is_some_and(|plan| plan.requalify(revision, &self.images).is_some())
                    })
                    .take(32)
                    .cloned()
                    .collect();
                if !unprojected.is_empty() {
                    let chunk_size = unprojected.len().div_ceil(2).max(4);
                    for chunk in unprojected.chunks(chunk_size) {
                        let batch = chunk.to_vec();
                        let projection =
                            PlanProjection::new(self.pools.reader(), self.images.clone());
                        let count = batch.len();
                        preparation.plan_jobs.push(workers.prepare_owned(
                            "plan_projection",
                            count,
                            move || projection.build_batch(&batch),
                        ));
                    }
                }
            }
        }
        while let Some(program) = logical.get(preparation.prepared) {
            if self.has_pending_image_import(program) {
                if !preparation.is_empty() || wait_pending {
                    return Ok(PreparedIssue::GuardedImage);
                }
                // An empty optional-selection cut has applied no effects.
                preparation.aliases = None;
                self.import_guarded_images(device, program.texture_import_candidates())?;
                preparation.observation = memory::CpuWriteObservation::default();
            }
            let (input, capture_loan) = self.capture_issue_input(
                device,
                space,
                program,
                &preparation.inputs,
                Some(&mut preparation.observation),
            )?;
            self.append_issue_input(device, capture_loan, preparation, program, input)?;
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
            self.prepare_issue_prefix(device, space, logical, &mut preparation, false)?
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
                self.prepare_issue_prefix(device, space, logical, &mut preparation, false)?,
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
        for job in preparation.plan_jobs.drain(..) {
            job.cancel_deferred();
        }
        let prefix = preparation
            .aliases
            .take()
            .unwrap_or_else(|| self.aliases.prefix(preparation.workers.clone()));
        let programs = prefix.programs();
        let aliases = {
            let _issue = platform::frame_trace::Span::begin(
                "nvn_issue",
                format_args!("link_programs={programs}"),
            );
            let _aliases = platform::frame_trace::Span::begin(
                "nvn_issue_aliases",
                format_args!("link_programs={programs}"),
            );
            prefix.seal(device)?
        };
        let leading_seeds = std::mem::take(&mut preparation.leading_seeds);
        preparation.chunk_touched.clear();
        let leading_seed = (!leading_seeds.is_empty())
            .then(|| seed::Seed::record_ranges(device, &leading_seeds))
            .transpose()?;
        let inputs = match std::mem::take(&mut preparation.inputs).seal() {
            Ok(inputs) => inputs,
            Err(error) => {
                // Encoding precedes guard geometry in the original fault order.
                aliases.finish()?;
                return Err(error);
            }
        };
        self.submit_captured_on(device, space, inputs, aliases, producer, leading_seed)
    }
}
