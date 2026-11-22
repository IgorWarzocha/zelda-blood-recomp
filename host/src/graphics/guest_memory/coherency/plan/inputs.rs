//! CPU inputs belong to their operation's ordered cut, not the eventual flush.
use super::*;
use crate::graphics::guest_memory::raw_words::{Projection, SeedRange};

#[derive(Default)]
pub(in crate::graphics) struct IssueInputs {
    raw: residency::Intervals<Backing>,
    images: ImageWrites,
    blocked: residency::Intervals<()>,
    stamps: BTreeMap<SourceRange, Option<Arc<CpuSourceStamp>>>,
    seeds: Vec<seed::Seed>,
    operations: usize,
    copied: u64,
    reused: u64,
    copies: usize,
}

/// The original plan and bytes of one candidate. Capture grants no write
/// authority; a rejected condition may retain its seed without its body effects.
pub(in crate::graphics) struct OperationInput {
    original: nvn::Program,
    pub(super) plan: Arc<Plan>,
    seed: Option<seed::Seed>,
    words: Projection,
    counts: Option<(u64, u64, usize)>,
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

    /// Lend this input's original captured fragments by move. The caller
    /// returns the loan if a later consumer still needs this operation.
    pub(in crate::graphics::guest_memory) fn word_loan<'a>(
        &mut self,
        space: &'a SharedSpace,
    ) -> WordLoan<'a> {
        WordLoan::with_projection(Some(space), std::mem::take(&mut self.words))
    }

    pub(in crate::graphics::guest_memory) fn retain_words(&mut self, loan: WordLoan<'_>) {
        self.words = loan.into_projection();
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
        if let Some((copied, reused, copies)) = input.counts.take() {
            self.copied += copied;
            self.reused += reused;
            self.copies += copies;
        }
        if let Some(seed) = input.seed.take() {
            for (key, stamp) in &seed.stamps {
                self.stamps.insert(*key, stamp.clone());
            }
            self.seeds.push(seed);
        }
    }

    pub(in crate::graphics) fn admit(&mut self, mut input: OperationInput) {
        self.admit_seed(&mut input);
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

    pub(in crate::graphics::guest_memory::coherency) fn stamp(
        &self,
        key: &SourceRange,
    ) -> Option<&Option<Arc<CpuSourceStamp>>> {
        self.stamps.get(key)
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
        let counts = Some((staged.copied(), staged.reused_bytes, staged.runs.len()));
        let seed = self.coherence.seed(device, space, staged)?;
        Ok((
            OperationInput {
                original: program.clone(),
                plan,
                seed,
                words: Projection::default(),
                counts,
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
    ) -> Result<nvn::Submission, BootFault> {
        let _issue = platform::frame_trace::Span::begin(
            "nvn_issue",
            format_args!("input_operations={}", inputs.operations),
        );
        platform::frame_trace::event(
            "nvn_input_bytes",
            format_args!(
                "programs={} copied={} unchanged={} copies={}",
                inputs.operations, inputs.copied, inputs.reused, inputs.copies
            ),
        );
        let IssueInputs {
            raw, images, seeds, ..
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
        let receipt = match prepare.and_then(|()| aliases.submit(device)) {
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
        for seed in seeds {
            seed.trace_video(&receipt);
            self.coherence.commit_seed(seed.stamps);
        }
        self.coherence
            .authority
            .commit(armed, guards, &receipt, writes, images)?;
        Ok(receipt)
    }
}
