//! CPU inputs belong to their operation's ordered cut, not the eventual flush.
use super::preservation::Protection;
use super::*;
use crate::graphics::guest_memory::raw_words::SeedRange;
use std::sync::MutexGuard;

#[derive(Default)]
pub(in crate::graphics) struct IssueInputs {
    raw: residency::Intervals<Backing>,
    blocked: residency::Intervals<()>,
    admitted: AdmittedInputs,
}

/// Writer/guard geometry sealed once from the exact admitted prefix. Mutable
/// observer destinations, preservation generations and guard gaps stay live
/// at native acceptance.
pub(super) struct CapturedInputs {
    writes: Writes,
    guards: Vec<Range<u64>>,
    pending_writes: residency::Intervals<()>,
    admitted: AdmittedInputs,
}

#[derive(Default)]
struct AdmittedInputs {
    images: ImageWrites,
    sources: sources::Sources,
    seeds: Vec<seed::Seed>,
    operations: usize,
    copied: u64,
    reused: u64,
    copies: usize,
    direct: u64,
    trace: input_trace::Accepted,
    protections: Vec<Protection>,
    preservation: PreservationCounts,
}

#[derive(Default)]
struct PreservationCounts {
    gates: usize,
    predecessors: usize,
    bytes: u64,
    extra_copied: u64,
}

/// The original plan and bytes of one candidate. Capture grants no write
/// authority; a rejected condition may retain its seed without its body effects.
pub(in crate::graphics) struct OperationInput {
    original: nvn::Program,
    pub(super) plan: Arc<Plan>,
    seed: Option<seed::Seed>,
    report_demands: Vec<nvn::PhysicalSlice>,
    counts: Option<(u64, u64, usize, u64)>,
    trace: Option<input_trace::Rows>,
}

impl OperationInput {
    pub(in crate::graphics::guest_memory) fn aliases(&self) -> &residency::AliasPoints {
        &self.plan.aliases
    }

    pub(super) fn alias_input(
        &mut self,
    ) -> (
        &[residency::AliasPoint],
        Vec<nvn::PhysicalSlice>,
        Option<&mut crate::graphics::guest_memory::lineage::MaterialImages>,
    ) {
        let trace = if crate::graphics::guest_memory::texture::diagnostics::enabled() {
            self.trace
                .as_mut()
                .map(|trace| &mut trace.lineage.materials)
        } else {
            None
        };
        (
            &self.plan.aliases,
            std::mem::take(&mut self.report_demands),
            trace,
        )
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
    pub(super) fn seal(self) -> Result<CapturedInputs, BootFault> {
        let writes: Writes = self
            .raw
            .into_ranges()
            .map(|(range, Backing(pool))| CpuSpan { pool, range })
            .collect();
        let guards = publication::scopes(
            writes
                .iter()
                .map(|write| (write.range.start, write.size()))
                .chain(self.admitted.images.keys().map(|page| (*page, PAGE_SIZE))),
        )?;
        Ok(CapturedInputs {
            writes,
            guards,
            pending_writes: self.blocked,
            admitted: self.admitted,
        })
    }

    /// The caller inserts this seed at the current physical program boundary
    /// before taking it. It does not admit a possibly skipped body's writers.
    pub(in crate::graphics) fn admit_seed(&mut self, input: &mut OperationInput) {
        if let Some((copied, reused, copies, direct)) = input.counts.take() {
            self.admitted.copied += copied;
            self.admitted.reused += reused;
            self.admitted.copies += copies;
            self.admitted.direct += direct;
        }
        if let Some(seed) = input.seed.take() {
            self.admit_physical_seed(seed);
        }
    }

    fn admit_physical_seed(&mut self, mut seed: seed::Seed) {
        self.admitted
            .sources
            .stage(std::mem::take(&mut seed.stamps));
        self.admitted.seeds.push(seed);
    }

    pub(super) fn admit_preservation(
        &mut self,
        protection: Option<Protection>,
        extra: Option<seed::Seed>,
        predecessors: usize,
    ) {
        if protection.is_some() || predecessors != 0 {
            self.admitted.preservation.gates += 1;
            self.admitted.preservation.predecessors += predecessors;
        }
        if let Some(protection) = protection {
            self.admitted.preservation.bytes += protection.bytes();
            self.admitted.protections.push(protection);
        }
        if let Some(extra) = extra {
            self.admitted.preservation.extra_copied += extra
                .physical
                .iter()
                .map(|s| s.range.end - s.range.start)
                .sum::<u64>();
            self.admit_physical_seed(extra);
        }
    }

    pub(super) fn resident_predicate_word(&self, state: &State, word: predicate::CpuWord) -> bool {
        let bytes = word.at..word.at + 8;
        let page = word.at & !(PAGE_SIZE - 1);
        for images in [&self.admitted.images, &state.images] {
            if images.range(page..bytes.end).any(|(_, row)| {
                row.iter().any(|image| {
                    image
                        .parts
                        .iter()
                        .any(|part| part.cpu.start < bytes.end && bytes.start < part.cpu.end)
                })
            }) {
                return false;
            }
        }
        // A partial prefix write still needs the canonical holes that the
        // ordinary comparison captures. A newer foreign owner cannot lend bytes.
        let current = self
            .raw
            .overlaps(bytes.clone())
            .next()
            .or_else(|| state.raw.overlaps(bytes.clone()).next());
        current.is_some_and(|(span, owner)| {
            span == bytes && owner.0.serial == word.serial && owner.0.is_live()
        })
    }

    pub(super) fn raw_holes(
        &self,
        range: Range<u64>,
        owner: &Backing,
    ) -> Result<Vec<Range<u64>>, &'static str> {
        if self
            .raw
            .overlaps(range.clone())
            .any(|(_, old)| old != owner)
        {
            return Err("preservation-foreign-prefix");
        }
        Ok(self.raw.gaps(range))
    }

    pub(super) fn protection_count(&self) -> usize {
        self.admitted.protections.len()
    }

    pub(super) fn protection_generation(&self, page: u64) -> Option<u64> {
        self.admitted
            .protections
            .iter()
            .find_map(|guard| guard.generation(page))
    }

    pub(super) fn admit(&mut self, mut input: OperationInput, gpu_gated: bool) {
        self.admit_seed(&mut input);
        if let Some(trace) = input.trace.take() {
            self.admitted.trace.admit(trace, gpu_gated);
        }
        for write in input.plan.writes.iter() {
            self.raw
                .set(write.range.clone(), Backing(write.pool.clone()));
            self.blocked.set(write.range.clone(), ());
        }
        for (&page, images) in &input.plan.images {
            let row = self.admitted.images.entry(page).or_default();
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
        self.admitted.operations += 1;
    }

    pub(in crate::graphics::guest_memory::coherency) fn holes<'a>(
        &'a self,
        range: &'a Range<u64>,
    ) -> impl Iterator<Item = Range<u64>> + 'a {
        self.blocked.holes(range)
    }

    pub(in crate::graphics::guest_memory::coherency) fn sources(&self) -> &sources::Sources {
        &self.admitted.sources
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
        let plan = self.plan_issue_input(device, program, pending)?;
        self.capture_planned_input(device, space, program, pending, plan, None)
    }

    pub(super) fn plan_issue_input(
        &mut self,
        device: &nvn::Device,
        program: &nvn::Program,
        pending: &IssueInputs,
    ) -> Result<Arc<Plan>, BootFault> {
        let plan = self
            .coherence
            .plans
            .select(device, &self.pools, &self.images, program)?;
        self.coherence.authority.lock()?.check_planes(
            plan.buffers.reads.iter().map(|(pool, range)| (pool, range)),
            &plan.writes,
            &plan.images,
        )?;
        planes::check(
            &pending.raw,
            &pending.admitted.images,
            None,
            plan.buffers.reads.iter().map(|(pool, range)| (pool, range)),
            &plan.writes,
            &plan.images,
        )?;
        Ok(plan)
    }

    pub(super) fn capture_planned_input<'a>(
        &mut self,
        device: &nvn::Device,
        space: &'a SharedSpace,
        program: &nvn::Program,
        pending: &IssueInputs,
        plan: Arc<Plan>,
        mut memory: Option<MutexGuard<'a, memory::AddressSpace>>,
    ) -> Result<(OperationInput, WordLoan<'a>), BootFault> {
        let mut staged = Staging::new(device);
        staged.trace_plan = input_trace::active().then_some(&plan.buffers.trace);
        if staged.trace_plan.is_some() {
            staged
                .trace_rows
                .lineage
                .observe(&plan.buffers.trace.lineage, program);
        }
        let needs_loan = !plan.buffers.reads.is_empty() || plan.aliases.has_word_selectors();
        if memory.is_none() && needs_loan {
            memory = Some(locked_space(space)?);
        }
        if let Some(memory) = memory.as_deref_mut() {
            let _capture = platform::frame_trace::Span::begin(
                "nvn_input_capture",
                format_args!("reads={}", plan.buffers.reads.len()),
            );
            self.coherence.capture_ordered_inputs(
                memory,
                &plan.buffers.reads,
                &mut staged,
                pending,
            )?;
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
        let report_demands = if device.can_nominate_report_points()
            && program.needs_linking()
            && program.has_observation_writes()
        {
            self.coherence
                .fault_releases
                .blocked_destinations(&plan.writes)
        } else {
            Vec::new()
        };
        Ok((
            OperationInput {
                original: program.clone(),
                plan,
                seed,
                report_demands,
                counts,
                trace,
            },
            WordLoan::new(Some(space), memory),
        ))
    }

    /// Inputs and selection were already admitted in original order. Arm CPU
    /// guards once, submit that same physical sequence, then publish authority.
    pub(super) fn submit_captured_on(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        inputs: CapturedInputs,
        aliases: residency::AliasBatch,
        producer: Option<&nvn::Submission>,
    ) -> Result<nvn::Submission, BootFault> {
        let _issue = platform::frame_trace::Span::begin(
            "nvn_issue",
            format_args!("input_operations={}", inputs.admitted.operations),
        );
        let CapturedInputs {
            writes,
            guards,
            pending_writes,
            admitted:
                AdmittedInputs {
                    images,
                    seeds,
                    sources,
                    operations,
                    copied,
                    reused,
                    copies,
                    direct,
                    trace,
                    protections,
                    preservation,
                },
        } = inputs;
        let (releases, blocked) = self.coherence.fault_releases.destinations(&writes);
        let mut armed = Vec::new();
        let mut prearmed = residency::Intervals::default();
        let mut preserved_pages = 0;
        for (range, _) in protections.iter().flat_map(Protection::armed) {
            prearmed.set(range.clone(), ());
            preserved_pages += (range.end - range.start) / PAGE_SIZE;
        }
        let mut authority_pending = false;
        let prepare = (|| {
            let mut memory = locked_space(space)?;
            for protection in &protections {
                protection.validate()?;
            }
            self.coherence.authority.begin(&memory, pending_writes)?;
            authority_pending = true;
            let _arming = platform::frame_trace::Span::begin(
                "nvn_input_guards",
                format_args!("spans={}", guards.len()),
            );
            for span in &guards {
                let mut gaps = self.coherence.authority.lock()?.guards.gaps(span.clone());
                if prearmed.any() {
                    gaps = gaps
                        .into_iter()
                        .flat_map(|gap| prearmed.gaps(gap))
                        .collect();
                }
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
        let receipt = match prepare.and_then(|()| {
            aliases.submit_after_releasing(&self.aliases, device, producer, &releases, blocked)
        }) {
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
        for protection in protections {
            protection.accept(&mut armed);
        }
        self.aliases.commit(aliases, &receipt);
        self.aliases.commit_fault_releases(&releases, &receipt);
        for seed in seeds {
            seed.trace_video(&receipt);
        }
        self.coherence.sources.commit(sources);
        self.coherence
            .authority
            .commit(armed, guards, &receipt, writes, images)?;
        if preservation.gates != 0 {
            platform::frame_trace::event(
                "nvn_predicate_preservation",
                format_args!(
                    "batch={} gates={} predecessor_fragments={} bytes={} extra_copied={} new_pages={preserved_pages}",
                    receipt.value(),
                    preservation.gates,
                    preservation.predecessors,
                    preservation.bytes,
                    preservation.extra_copied,
                ),
            );
        }
        if platform::frame_trace::event_enabled("nvn_input_bytes") {
            platform::frame_trace::event(
                "nvn_input_bytes",
                format_args!(
                    "batch={} programs={operations} copied={copied} unchanged={reused} copies={copies} direct={direct}",
                    receipt.value(),
                ),
            );
        }
        if nvn::input_authority_diagnostics() {
            trace.emit(receipt.value(), device);
        }
        Ok(receipt)
    }
}
