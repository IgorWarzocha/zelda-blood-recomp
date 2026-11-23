//! CPU inputs belong to their operation's ordered cut, not the eventual flush.
use super::*;
use crate::graphics::guest_memory::raw_words::SeedRange;

#[derive(Default)]
pub(in crate::graphics) struct IssueInputs {
    raw: residency::Intervals<Backing>,
    images: ImageWrites,
    blocked: residency::Intervals<()>,
    sources: sources::Sources,
    seeds: Vec<seed::Seed>,
    operations: usize,
    copied: u64,
    reused: u64,
    copies: usize,
    direct: u64,
    trace: input_trace::Accepted,
}

/// The original plan and bytes of one candidate. Capture grants no write
/// authority; a rejected condition may retain its seed without its body effects.
pub(in crate::graphics) struct OperationInput {
    original: nvn::Program,
    pub(super) plan: Arc<Plan>,
    seed: Option<seed::Seed>,
    counts: Option<(u64, u64, usize, u64)>,
    trace: Option<input_trace::Rows>,
}

impl OperationInput {
    pub(in crate::graphics::guest_memory) fn aliases(&self) -> &[residency::AliasPoint] {
        &self.plan.aliases
    }

    pub(in crate::graphics::guest_memory) fn seeds(&self) -> &[SeedRange] {
        self.seed.as_ref().map_or(&[], |seed| &seed.physical)
    }

    pub(in crate::graphics::guest_memory) fn matches(&self, program: &nvn::Program) -> bool {
        self.original.lifetime_key().0 == program.lifetime_key().0
    }

    pub(in crate::graphics) fn record_seed(
        &self,
        device: &nvn::Device,
    ) -> Result<Option<nvn::Program>, BootFault> {
        self.seed
            .as_ref()
            .map(|seed| seed.record(device))
            .transpose()
    }
}

impl IssueInputs {
    /// The caller inserts this seed at the current physical program boundary
    /// before taking it. It does not admit a possibly skipped body's writers.
    pub(in crate::graphics) fn admit_seed(&mut self, input: &mut OperationInput) {
        if let Some((copied, reused, copies, direct)) = input.counts.take() {
            self.copied += copied;
            self.reused += reused;
            self.copies += copies;
            self.direct += direct;
        }
        if let Some(mut seed) = input.seed.take() {
            self.sources.stage(std::mem::take(&mut seed.stamps));
            self.seeds.push(seed);
        }
    }

    pub(super) fn admit(&mut self, mut input: OperationInput, gpu_gated: bool) {
        self.admit_seed(&mut input);
        if let Some(trace) = input.trace.take() {
            self.trace.admit(trace, gpu_gated);
        }
        for write in &input.plan.writes {
            self.raw
                .set(write.range.clone(), Backing(write.pool.clone()));
            self.blocked.set(write.range.clone(), ());
        }
        for (&page, images) in &input.plan.images {
            let row = self.images.entry(page).or_default();
            for image in images {
                if row.iter().any(|old| old.read.key == image.read.key) {
                    continue;
                }
                for part in &*image.parts {
                    self.blocked.set(part.cpu.clone(), ());
                }
                row.push(image.clone());
            }
        }
        self.operations += 1;
    }

    pub(in crate::graphics::guest_memory::coherency) fn gaps(
        &self,
        range: Range<u64>,
    ) -> Vec<Range<u64>> {
        self.blocked.gaps(range)
    }

    pub(in crate::graphics::guest_memory::coherency) fn sources(&self) -> &sources::Sources {
        &self.sources
    }
}

impl Resources {
    /// The issue owner has already established any guarded-image import cut.
    /// No submission, input recapture or authority mutation occurs here.
    pub(in crate::graphics::guest_memory) fn capture_issue_input<'a>(
        &mut self,
        device: &nvn::Device,
        space: &'a SharedSpace,
        program: &nvn::Program,
        pending: &IssueInputs,
    ) -> Result<(OperationInput, WordLoan<'a>), BootFault> {
        let plan = self
            .coherence
            .plans
            .select(&self.pools, &self.images, program)?;
        self.coherence.authority.lock()?.check_planes(
            plan.reads.iter().map(|(pool, range)| (pool, range)),
            &plan.writes,
            &plan.images,
        )?;
        planes::check(
            &pending.raw,
            &pending.images,
            None,
            plan.reads.iter().map(|(pool, range)| (pool, range)),
            &plan.writes,
            &plan.images,
        )?;
        let mut staged = Staging::new(device);
        staged.trace_plan = input_trace::active().then_some(&plan.trace);
        let needs_loan = !plan.reads.is_empty()
            || plan
                .aliases
                .iter()
                .any(residency::AliasPoint::has_word_selectors);
        let mut memory = needs_loan.then(|| locked_space(space)).transpose()?;
        if let Some(memory) = memory.as_deref_mut() {
            let _capture = platform::frame_trace::Span::begin(
                "nvn_input_capture",
                format_args!("reads={}", plan.reads.len()),
            );
            let mut observation = memory.cpu_write_observation();
            for (pool, range) in &plan.reads {
                self.coherence.capture_pending(
                    memory,
                    pool,
                    range.clone(),
                    &mut observation,
                    &mut staged,
                    pending,
                )?;
            }
        }
        let counts = Some((
            staged.copied(),
            staged.reused_bytes,
            staged.runs.len(),
            staged.direct_bytes,
        ));
        let trace = staged.trace_plan.is_some().then(|| {
            let mut rows = std::mem::take(&mut staged.trace_rows);
            rows.identify(program);
            rows
        });
        let seed = self.coherence.seed(device, space, staged)?;
        Ok((
            OperationInput {
                original: program.clone(),
                plan,
                seed,
                counts,
                trace,
            },
            WordLoan::new(Some(space), memory),
        ))
    }

    /// Inputs and selection were already admitted in original order. Arm CPU
    /// guards once, submit that same physical sequence, then publish authority.
    pub(in crate::graphics::guest_memory) fn submit_captured_on(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        inputs: IssueInputs,
        aliases: residency::AliasBatch<'_>,
        producer: Option<&nvn::Submission>,
    ) -> Result<nvn::Submission, BootFault> {
        let _issue = platform::frame_trace::Span::begin(
            "nvn_issue",
            format_args!("input_operations={}", inputs.operations),
        );
        let IssueInputs {
            raw,
            blocked: _,
            images,
            seeds,
            sources,
            operations,
            copied,
            reused,
            copies,
            direct,
            trace,
        } = inputs;
        let writes: Writes = raw
            .into_ranges()
            .map(|(range, Backing(pool))| CpuSpan { pool, range })
            .collect();
        let guards = publication::scopes(
            writes
                .iter()
                .map(|write| (write.range.start, write.size()))
                .chain(images.keys().map(|page| (*page, PAGE_SIZE))),
        )?;
        let releases = self.coherence.fault_releases.destinations(&writes);
        let mut armed = Vec::new();
        let mut authority_pending = false;
        let prepare = (|| {
            let mut memory = locked_space(space)?;
            self.coherence.authority.begin(&memory, &writes, &images)?;
            authority_pending = true;
            let _arming = platform::frame_trace::Span::begin(
                "nvn_input_guards",
                format_args!("spans={}", guards.len()),
            );
            for span in &guards {
                let gaps = self.coherence.authority.lock()?.guards.gaps(span.clone());
                for gap in gaps {
                    let mut lo = gap.start;
                    while lo < gap.end {
                        let map = memory.query(GuestAddr::new(lo)).map_err(mem)?;
                        let end = gap.end.min(add(map.base.get(), map.size)?);
                        if end <= lo {
                            return Err(fault("empty CPU guard mapping"));
                        }
                        let generation = memory
                            .arm_gpu_write(GuestAddr::new(lo), end - lo)
                            .map_err(mem)?;
                        armed.push((lo..end, generation));
                        lo = end;
                    }
                }
            }
            Ok(())
        })();
        let receipt = match prepare
            .and_then(|()| aliases.submit_after_releasing(device, producer, &releases))
        {
            Ok(receipt) => receipt,
            Err(error) => {
                if authority_pending {
                    self.coherence
                        .authority
                        .rollback(&*locked_space(space)?, &armed)?;
                }
                return Err(error);
            }
        };
        self.aliases.commit(aliases, &receipt);
        self.aliases.commit_fault_releases(&releases, &receipt);
        for seed in seeds {
            seed.trace_video(&receipt);
        }
        self.coherence.sources.commit(sources);
        self.coherence
            .authority
            .commit(armed, guards, &receipt, writes, images)?;
        if nvn::input_authority_diagnostics() {
            platform::frame_trace::event(
                "nvn_input_bytes",
                format_args!(
                    "batch={} programs={operations} copied={copied} unchanged={reused} copies={copies} direct={direct}",
                    receipt.value(),
                ),
            );
            trace.emit(receipt.value(), device);
        }
        Ok(receipt)
    }
}
