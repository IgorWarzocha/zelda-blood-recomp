//! CPU inputs belong to their operation's ordered cut, not the eventual flush.
use super::preservation::Protection;
use super::*;
use crate::graphics::guest_memory::raw_words::SeedRange;
use std::sync::MutexGuard;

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
    imported: u64,
    snapshot_bytes: u64,
    imported_draws: u64,
    resident_dirty: u64,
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
    physical: Option<nvn::Program>,
    imported: Option<(u64, u64, u64)>,
    pub(super) plan: Arc<Plan>,
    seed: Option<seed::Seed>,
    counts: Option<(u64, u64, usize, u64)>,
    trace: Option<input_trace::Rows>,
}

pub(super) enum InputCut<'a> {
    Baseline,
    Unconditional(Option<&'a residency::AliasPrefix>),
}

impl OperationInput {
    pub(super) fn physical(&self, original: &nvn::Program) -> nvn::Program {
        self.physical.as_ref().unwrap_or(original).clone()
    }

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
        if let Some(seed) = input.seed.take() {
            self.admit_physical_seed(seed);
        }
    }

    fn admit_physical_seed(&mut self, mut seed: seed::Seed) {
        self.sources.stage(std::mem::take(&mut seed.stamps));
        self.seeds.push(seed);
    }

    pub(super) fn admit_preservation(
        &mut self,
        protection: Option<Protection>,
        extra: Option<seed::Seed>,
        predecessors: usize,
    ) {
        if protection.is_some() || predecessors != 0 {
            self.preservation.gates += 1;
            self.preservation.predecessors += predecessors;
        }
        if let Some(protection) = protection {
            self.preservation.bytes += protection.bytes();
            self.protections.push(protection);
        }
        if let Some(extra) = extra {
            self.preservation.extra_copied += extra
                .physical
                .iter()
                .map(|s| s.range.end - s.range.start)
                .sum::<u64>();
            self.admit_physical_seed(extra);
        }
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
        self.protections.len()
    }

    pub(super) fn protection_generation(&self, page: u64) -> Option<u64> {
        self.protections
            .iter()
            .find_map(|guard| guard.generation(page))
    }

    pub(super) fn admit(&mut self, mut input: OperationInput, gpu_gated: bool) {
        self.admit_seed(&mut input);
        if let Some((imported, copied, dirty)) = input.imported {
            self.imported += imported;
            self.snapshot_bytes += copied;
            self.imported_draws += 1;
            self.resident_dirty += dirty;
        }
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
    pub(super) fn capture_issue_input<'a>(
        &mut self,
        device: &nvn::Device,
        space: &'a SharedSpace,
        program: &nvn::Program,
        pending: &IssueInputs,
        cut: InputCut<'_>,
    ) -> Result<(OperationInput, WordLoan<'a>), BootFault> {
        let plan = self.plan_issue_input(program, pending)?;
        self.capture_planned_input(device, space, program, pending, plan, None, cut)
    }

    pub(super) fn plan_issue_input(
        &mut self,
        program: &nvn::Program,
        pending: &IssueInputs,
    ) -> Result<Arc<Plan>, BootFault> {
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
        cut: InputCut<'_>,
    ) -> Result<(OperationInput, WordLoan<'a>), BootFault> {
        let mut staged = Staging::new(device);
        staged.trace_plan = input_trace::active().then_some(&plan.trace);
        let needs_loan = !plan.reads.is_empty()
            || plan
                .aliases
                .iter()
                .any(residency::AliasPoint::has_word_selectors);
        if memory.is_none() && needs_loan {
            memory = Some(locked_space(space)?);
        }
        let (mut physical, mut imported) = (None, None);
        if let Some(memory) = memory.as_deref_mut() {
            let _capture = platform::frame_trace::Span::begin(
                "nvn_input_capture",
                format_args!("reads={}", plan.reads.len()),
            );
            let mut observation = memory.cpu_write_observation();
            #[cfg(target_os = "linux")]
            let replacement = match cut {
                InputCut::Unconditional(prefix) => self.readonly_storage(
                    device,
                    memory,
                    &mut observation,
                    program,
                    &plan,
                    pending,
                    prefix,
                )?,
                InputCut::Baseline => None,
            };
            #[cfg(not(target_os = "linux"))]
            let _ = cut;
            for (pool, range) in &plan.reads {
                #[cfg(target_os = "linux")]
                if let Some(replaced) = replacement.as_ref().filter(|r| {
                    r.pool == pool.serial
                        && range.start <= r.range.start
                        && r.range.end <= range.end
                }) {
                    for part in [
                        range.start..replaced.range.start,
                        replaced.range.end..range.end,
                    ] {
                        if !part.is_empty() {
                            self.coherence.capture_pending(
                                memory,
                                pool,
                                part,
                                &mut observation,
                                &mut staged,
                                pending,
                            )?;
                        }
                    }
                    continue;
                }
                self.coherence.capture_pending(
                    memory,
                    pool,
                    range.clone(),
                    &mut observation,
                    &mut staged,
                    pending,
                )?;
            }
            #[cfg(target_os = "linux")]
            {
                if let Some(row) = replacement {
                    imported = Some((
                        row.range.end - row.range.start,
                        row.copied,
                        row.resident_dirty,
                    ));
                    physical = Some(row.program);
                }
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
                physical,
                imported,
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
            imported,
            snapshot_bytes,
            imported_draws,
            resident_dirty,
            trace,
            protections,
            preservation,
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
            self.coherence.authority.begin(&memory, &writes, &images)?;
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
        if imported_draws != 0 {
            platform::frame_trace::event(
                "nvn_dma_buf_payload_accepted",
                format_args!(
                    "batch={} draws={imported_draws} captured_bytes={imported} host_snapshot_bytes={snapshot_bytes} resident_dirty_bytes={resident_dirty}",
                    receipt.value()
                ),
            );
        }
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
