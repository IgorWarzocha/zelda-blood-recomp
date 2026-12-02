//! CPU inputs belong to their operation's ordered cut, not the eventual flush.
use super::gate::ResidentCompare;
use super::preservation::Protection;
use super::*;
use crate::graphics::guest_memory::raw_words::SeedRange;
mod live;
pub(super) use live::InputFailure;

#[derive(Default)]
pub(in crate::graphics) struct IssueInputs {
    pub(super) writers: PendingWrites,
    admitted: AdmittedInputs,
}

/// Writer/guard geometry sealed once from the exact admitted prefix. Mutable
/// observer destinations, preservation generations and guard gaps stay live
/// at native acceptance.
pub(super) struct CapturedInputs {
    guards: Vec<Range<u64>>,
    pending_writes: PendingWrites,
    admitted: AdmittedInputs,
}

#[derive(Default)]
struct AdmittedInputs {
    images: ImageWrites,
    linear_stamps: LinearStamps,
    direct_writes: Vec<CpuSpan>,
    sources: sources::Sources,
    operations: usize,
    counts: InputCounts,
    protections: Vec<Protection>,
    preservation: PreservationCounts,
    compares: CompareCounts,
}

#[derive(Default)]
struct InputCounts {
    copied: u64,
    reused: u64,
    copies: usize,
    direct: u64,
    first_write_bytes: u64,
    first_write_pages: u64,
}

#[derive(Default)]
struct CompareCounts {
    inline: usize,
    pending: usize,
    committed: usize,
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
    pub(super) linear_upload: Option<nvn::Program>,
    linear_stamps: LinearStamps,
    report_demands: Vec<nvn::PhysicalSlice>,
    counts: Option<InputCounts>,
}

type LinearStamps = Vec<(Arc<residency::LinearInput>, Arc<CpuSourceStamp>)>;

impl OperationInput {
    pub(in crate::graphics::guest_memory) fn aliases(&self) -> &residency::AliasPoints {
        &self.plan.aliases
    }

    pub(super) fn alias_input(&mut self) -> (&[residency::AliasPoint], Vec<nvn::PhysicalSlice>) {
        (&self.plan.aliases, std::mem::take(&mut self.report_demands))
    }

    pub(in crate::graphics::guest_memory) fn seeds(&self) -> &[SeedRange] {
        self.seed.as_ref().map_or(&[], |seed| &seed.physical)
    }

    pub(in crate::graphics::guest_memory) fn matches(&self, program: &nvn::Program) -> bool {
        self.original.lifetime_key().0 == program.lifetime_key().0
    }

    pub(in crate::graphics) fn has_seed(&self) -> bool {
        self.seed.is_some()
    }

    pub(in crate::graphics) fn take_seed_ranges(
        &mut self,
    ) -> Option<Vec<(nvn::PhysicalSlice, nvn::PhysicalSlice)>> {
        self.seed.as_mut().map(seed::Seed::take_ranges)
    }

    pub(in crate::graphics) fn record_seed(
        &self,
        device: &nvn::Device,
    ) -> Result<Option<nvn::Program>, BootFault> {
        self.seed
            .as_ref()
            .map(|seed| seed.record_linkable(device))
            .transpose()
    }
}

impl IssueInputs {
    pub(super) fn seal(self) -> Result<CapturedInputs, BootFault> {
        let guards = publication::scopes(
            self.writers
                .raw
                .ranges()
                .map(|(range, _)| (range.start, range.end - range.start))
                .chain(self.admitted.images.keys().map(|page| (*page, PAGE_SIZE))),
        )?;
        Ok(CapturedInputs {
            guards,
            pending_writes: self.writers,
            admitted: self.admitted,
        })
    }

    /// The caller inserts this seed at the current physical program boundary
    /// before taking it. It does not admit a possibly skipped body's writers.
    pub(in crate::graphics) fn admit_seed(&mut self, input: &mut OperationInput) {
        self.admitted.linear_stamps.append(&mut input.linear_stamps);
        if let Some(counts) = input.counts.take() {
            self.admitted.counts.copied += counts.copied;
            self.admitted.counts.reused += counts.reused;
            self.admitted.counts.copies += counts.copies;
            self.admitted.counts.direct += counts.direct;
            self.admitted.counts.first_write_bytes += counts.first_write_bytes;
            self.admitted.counts.first_write_pages += counts.first_write_pages;
        }
        if let Some(seed) = input.seed.take() {
            self.admit_physical_seed(seed);
        }
    }

    fn admit_physical_seed(&mut self, mut seed: seed::Seed) {
        self.admitted
            .sources
            .stage(std::mem::take(&mut seed.stamps));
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

    pub(super) fn resident_predicate_word(
        &self,
        state: &State,
        word: predicate::CpuWord,
    ) -> Option<bool> {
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
                return None;
            }
        }
        // A partial prefix write still needs the canonical holes that the
        // ordinary comparison captures. A newer foreign owner cannot lend bytes.
        let pending = self.writers.raw.overlaps(bytes.clone()).next();
        let from_pending = pending.is_some();
        if let Some((span, owner)) = pending.or_else(|| state.raw.overlaps(bytes.clone()).next()) {
            return (span == bytes && owner.0.serial == word.serial && owner.0.is_live())
                .then_some(from_pending);
        }
        if raw_words::is_direct_coherent_bda(word.physical, 8) {
            let from_direct_pending = self
                .admitted
                .direct_writes
                .iter()
                .any(|w| w.pool.serial == word.serial && w.range.start < bytes.end && bytes.start < w.range.end);
            return Some(from_direct_pending);
        }
        None
    }

    pub(super) fn admit_inline_compare(&mut self, proof: ResidentCompare) {
        if let Some((pending, committed)) = proof.traced_reads {
            self.admitted.compares.inline += 1;
            self.admitted.compares.pending += pending;
            self.admitted.compares.committed += committed;
        }
    }

    pub(super) fn raw_holes(
        &self,
        range: Range<u64>,
        owner: &Backing,
    ) -> Result<Vec<Range<u64>>, &'static str> {
        if self
            .writers
            .raw
            .overlaps(range.clone())
            .any(|(_, old)| old != owner)
        {
            return Err("preservation-foreign-prefix");
        }
        Ok(self.writers.raw.gaps(range))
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

    pub(super) fn admit_body(&mut self, input: OperationInput) {
        debug_assert!(input.counts.is_none() && input.seed.is_none());
        // Direct-coherent raw buffer writes go straight to shared.canonical
        // without UFFD page guards; keep UFFD guards strictly for shadow pools
        // and optimal VkImage writes (`image_raw_writes` + `images`).
        for write in input.plan.buffers.writes.iter() {
            if write.pool.is_direct_coherent() {
                self.admitted.direct_writes.push(write.clone());
            } else {
                self.writers
                    .raw
                    .set(write.range.clone(), Backing(write.pool.clone()));
            }
        }
        let img_writes = input.plan.image_raw_writes.as_ref();
        let mut idx = 0;
        let mut batch: smallvec::SmallVec<[Range<u64>; 32]> = smallvec::SmallVec::new();
        while idx < img_writes.len() {
            let pool = &img_writes[idx].pool;
            batch.clear();
            let mut prev_end = img_writes[idx].range.start;
            while idx < img_writes.len()
                && Arc::ptr_eq(&img_writes[idx].pool, pool)
                && img_writes[idx].range.start >= prev_end
            {
                let r = img_writes[idx].range.clone();
                prev_end = r.end;
                batch.push(r);
                idx += 1;
            }
            if batch.len() > 1 {
                self.writers.raw.set_disjoint(&batch, Backing(pool.clone()));
            } else if let Some(r) = batch.pop() {
                self.writers.raw.set(r, Backing(pool.clone()));
            }
        }
        for (&page, images) in &input.plan.images {
            let row = self.admitted.images.entry(page).or_default();
            for image in images {
                if row.iter().any(|old| old.read.key == image.read.key) {
                    continue;
                }
                for part in &*image.parts {
                    self.writers.converted.set(part.cpu.clone(), ());
                }
                row.push(image.clone());
            }
        }
        self.admitted.operations += 1;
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
        observation: Option<&mut memory::CpuWriteObservation>,
    ) -> Result<(OperationInput, WordLoan<'a>), BootFault> {
        let geometry = program.cpu_inputs(device).map_err(fault)?;
        let plan = self.select_issue_plan(program, geometry, None)?;
        let (input, loan, _) = self
            .capture_planned_input(device, space, program, pending, plan, None, observation)
            .map_err(InputFailure::ordered_fault)?;
        Ok((input, loan))
    }

    /// Inputs and selection were already admitted in original order. Arm CPU
    /// guards once, submit that same physical sequence, then publish authority.
    pub(super) fn submit_captured_on(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        inputs: CapturedInputs,
        aliases: residency::AliasBatch<nvn::BatchRecording>,
        producer: Option<&nvn::Submission>,
        leading_seed: Option<nvn::Program>,
    ) -> Result<nvn::Submission, BootFault> {
        let _issue = platform::frame_trace::Span::begin(
            "nvn_issue",
            format_args!("input_operations={}", inputs.admitted.operations),
        );
        let CapturedInputs {
            guards,
            pending_writes,
            admitted:
                AdmittedInputs {
                    images,
                    linear_stamps,
                    direct_writes,
                    sources,
                    operations,
                    counts:
                        InputCounts {
                            copied,
                            reused,
                            copies,
                            direct,
                            first_write_bytes,
                            first_write_pages,
                        },
                    compares:
                        CompareCounts {
                            inline: inline_compares,
                            pending: compare_pending_words,
                            committed: compare_committed_words,
                        },
                    protections,
                    preservation,
                },
        } = inputs;
        let mut armed = Vec::new();
        let mut prearmed = residency::Intervals::default();
        let mut preserved_pages = 0;
        for (range, _) in protections.iter().flat_map(Protection::armed) {
            prearmed.set(range.clone(), ());
            preserved_pages += (range.end - range.start) / PAGE_SIZE;
        }
        // Track physical ranges of optimal VkImage writes aliasing direct-coherent pools
        // so `raw_words` never peeks stale `shared.canonical` bytes under a VRAM image.
        let mut direct_image_shadows = Vec::new();
        for (range, Backing(pool)) in pending_writes.raw.ranges() {
            if pool.is_direct_coherent()
                && let Some(phys) = pool.cpu_physical_range(&range)
            {
                direct_image_shadows.push(phys);
            }
        }
        for row in images.values() {
            for image in row {
                for part in &*image.parts {
                    if let Some(pool) =
                        self.pools.find(part.cpu.start, part.cpu.end - part.cpu.start)
                        && pool.is_direct_coherent()
                        && let Some(phys) = pool.cpu_physical_range(&part.cpu)
                    {
                        direct_image_shadows.push(phys);
                    }
                }
            }
        }
        // Only immutable guard geometry overlaps recording. A live observer
        // and PTE changes belong after the original FIFO recording verdict.
        let aliases = aliases.finish()?;
        let (releases, blocked) = self
            .coherence
            .fault_releases
            .destinations(&pending_writes.raw);
        let mut authority_pending = false;
        let needs_guard_arming = !guards.is_empty()
            || !protections.is_empty()
            || pending_writes.raw.any()
            || pending_writes.converted.any();
        let prepare = (|| {
            if !needs_guard_arming {
                return Ok(());
            }
            let mut memory = locked_space(space)?;
            for protection in &protections {
                protection.validate()?;
            }
            let gaps = self.coherence.authority.begin_arming(
                &memory,
                pending_writes,
                &guards,
                &prearmed,
            )?;
            authority_pending = true;
            let _arming = platform::frame_trace::Span::begin(
                "nvn_input_guards",
                format_args!("scopes={} gaps={}", guards.len(), gaps.len()),
            );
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
            Ok(())
        })();
        let receipt = match prepare.and_then(|()| {
            aliases.submit_after_releasing_seeded(
                &self.aliases,
                device,
                producer,
                &releases,
                blocked,
                leading_seed,
            )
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
        if !direct_writes.is_empty() {
            let mut phys_ranges: Vec<Range<u64>> = direct_writes
                .iter()
                .filter_map(|write| write.pool.cpu_physical_range(&write.range))
                .collect();
            raw_words::record_direct_raw_writes_batch(&mut phys_ranges, receipt.clone());
        }
        if !direct_image_shadows.is_empty() {
            raw_words::record_direct_image_writes_batch(&mut direct_image_shadows);
        }
        self.aliases.sync_pools(&self.pools);
        self.aliases.commit(aliases, &receipt, &releases);
        for (input, stamp) in linear_stamps {
            input.publish(stamp)?;
        }
        self.coherence.sources.commit(sources);
        if authority_pending {
            self.coherence
                .authority
                .commit(armed, guards, &receipt, images, direct_writes)?;
        } else if !direct_writes.is_empty() {
            self.coherence
                .authority
                .record_direct_writes(&receipt, direct_writes)?;
        }
        self.publish_fault_cut(device, receipt.value());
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
                    "batch={} programs={operations} copied={copied} unchanged={reused} copies={copies} direct={direct} first_write_bytes={first_write_bytes} first_write_pages={first_write_pages} inline_compares={inline_compares} compare_pending_words={compare_pending_words} compare_committed_words={compare_committed_words}",
                    receipt.value(),
                ),
            );
        }
        Ok(receipt)
    }
}
