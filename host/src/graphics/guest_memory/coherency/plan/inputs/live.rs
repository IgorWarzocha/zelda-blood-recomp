//! Acquire an operation's live CPU holes and preservation intent together.
//! No immutable source plan or detached worker owns these authority decisions.
use super::super::preservation::Wanted;
use super::*;
use crate::graphics::guest_memory::residency::AliasPrefix;
use std::{convert::Infallible, ops::ControlFlow};

pub(in crate::graphics::guest_memory::coherency::plan) enum InputFailure {
    Capture(BootFault),
    Preservation(&'static str),
}

impl From<BootFault> for InputFailure {
    fn from(error: BootFault) -> Self {
        Self::Capture(error)
    }
}

impl InputFailure {
    pub(super) fn ordered_fault(self) -> BootFault {
        match self {
            Self::Capture(error) => error,
            Self::Preservation(reason) => fault(reason),
        }
    }
}

pub(in crate::graphics::guest_memory::coherency::plan) struct PreservedInput {
    pub protection: Option<Protection>,
    pub extra: Option<(seed::Seed, nvn::Program)>,
    pub predecessors: usize,
}

impl Resources {
    pub(in crate::graphics::guest_memory::coherency::plan) fn capture_planned_input<'a>(
        &mut self,
        device: &nvn::Device,
        space: &'a SharedSpace,
        program: &nvn::Program,
        pending: &IssueInputs,
        plan: Arc<Plan>,
        gated: Option<(&AliasPrefix, bool)>,
        mut observation: Option<&mut memory::CpuWriteObservation>,
    ) -> Result<(OperationInput, WordLoan<'a>, Option<PreservedInput>), InputFailure> {
        let mut staged = Staging::new(device);
        let reads = &plan.buffers.reads;
        let has_shadow_reads = reads.iter().any(|(pool, _)| !pool.is_direct_coherent());
        let needs_loan = has_shadow_reads
            || !plan.linear_inputs.is_empty()
            || (plan.aliases.has_word_selectors() && self.pools.has_shadow_cpu_pools());
        let mut memory = needs_loan.then(|| locked_space(space)).transpose()?;
        let mut holes = std::mem::take(&mut self.coherence.capture_holes);
        let admitted = (|| -> Result<_, InputFailure> {
            // SharedSpace excludes detached publication from changing the
            // accepted writer view before these exact holes are captured.
            let wanted = {
                let state = self.coherence.authority.lock()?;
                state.check_planes(
                    reads.iter().map(|(pool, range)| (pool, range)),
                    &plan.writes,
                    &plan.images,
                )?;
                planes::check(
                    &pending.writers.raw,
                    &pending.admitted.images,
                    None,
                    reads.iter().map(|(pool, range)| (pool, range)),
                    &plan.writes,
                    &plan.images,
                )?;
                let wanted = gated
                    .map(|(prefix, preserve_raw)| {
                        if preserve_raw {
                            let filtered: Vec<CpuSpan>;
                            let writes: &[CpuSpan] = if plan
                                .buffers
                                .writes
                                .iter()
                                .any(|w| w.pool.is_direct_coherent())
                            {
                                filtered = plan
                                    .buffers
                                    .writes
                                    .iter()
                                    .filter(|w| !w.pool.is_direct_coherent())
                                    .chain(plan.image_raw_writes.iter())
                                    .cloned()
                                    .collect();
                                &filtered
                            } else {
                                &plan.writes
                            };
                            Wanted::select(&self.aliases, &state, writes, pending, prefix)
                        } else {
                            Wanted::select(
                                &self.aliases,
                                &state,
                                &plan.image_raw_writes,
                                pending,
                                prefix,
                            )
                        }
                    })
                    .transpose()
                    .map_err(InputFailure::Preservation)?;
                if has_shadow_reads {
                    pending.prepare_holes(&state, reads, &mut holes);
                }
                wanted
            };
            let mut preserved = None;
            if let Some(wanted) = wanted {
                let mut receipt = PreservedInput {
                    protection: None,
                    extra: None,
                    predecessors: wanted.predecessors(),
                };
                if wanted.needs_cpu() {
                    if memory.is_none() {
                        memory = Some(
                            locked_space(space)
                                .map_err(|_| InputFailure::Preservation("preservation-memory"))?,
                        );
                    }
                    let current = memory.as_deref_mut().unwrap();
                    receipt.protection = Some(
                        wanted
                            .reserve(&self.coherence.authority, current, pending)
                            .map_err(InputFailure::Preservation)?,
                    );
                    receipt.extra = wanted
                        .capture_unread(&mut self.coherence, device, space, current, &plan)
                        .map_err(|_| InputFailure::Preservation("preservation-capture"))?;
                }
                preserved = Some(receipt);
            }
            if !holes.is_empty()
                && let Some(memory) = memory.as_deref_mut()
            {
                let _capture = platform::frame_trace::Span::begin(
                    "nvn_input_capture",
                    format_args!("reads={}", reads.len()),
                );
                self.coherence.capture_prepared_holes(
                    memory,
                    reads,
                    &plan.writes,
                    &mut holes,
                    &mut staged,
                    pending,
                    observation.as_deref_mut(),
                )?;
            }
            Ok(preserved)
        })();
        holes.clear();
        self.coherence.capture_holes = holes;
        let preserved = admitted?;
        let (linear_upload, linear_stamps) = if plan.linear_inputs.is_empty() {
            (None, Vec::new())
        } else {
            self.capture_linear_inputs(
                device,
                memory.as_deref_mut().unwrap(),
                &plan,
                pending,
                observation.unwrap_or(&mut CpuWriteObservation::default()),
            )?
        };
        let counts = Some(InputCounts {
            copied: staged.copied(),
            reused: staged.reused_bytes,
            copies: staged.runs.len(),
            direct: staged.direct_bytes,
            first_write_bytes: staged.first_write_bytes,
            first_write_pages: staged.first_write_pages,
        });
        let seed = self.coherence.seed(device, space, staged)?;
        let report_demands = if device.can_nominate_report_points()
            && program.needs_linking()
            && program.has_observation_writes()
        {
            self.coherence.fault_releases.blocked_destinations(
                plan.buffers
                    .writes
                    .iter()
                    .filter(|w| !w.pool.is_direct_coherent())
                    .chain(plan.image_raw_writes.iter())
                    .map(|write| (&write.pool, &write.range)),
            )
        } else {
            Vec::new()
        };
        Ok((
            OperationInput {
                original: program.clone(),
                plan,
                seed,
                linear_upload,
                linear_stamps,
                report_demands,
                counts,
            },
            WordLoan::new(Some(space), memory),
            preserved,
        ))
    }

    fn capture_linear_inputs(
        &self,
        device: &nvn::Device,
        memory: &mut memory::AddressSpace,
        plan: &Plan,
        pending: &IssueInputs,
        observation: &mut CpuWriteObservation,
    ) -> Result<(Option<nvn::Program>, LinearStamps), BootFault> {
        let mut copies = Vec::new();
        let mut stamps = Vec::new();
        for (image, input) in &plan.linear_inputs {
            let range = &input.range;
            let size = range.end - range.start;
            if memory
                .cpu_guard()
                .is_some_and(|g| g.overlaps(range.start, size))
                || pending.writers.overlaps(range.clone())
                || pending
                    .admitted
                    .direct_writes
                    .iter()
                    .any(|w| w.range.start < range.end && range.start < w.range.end)
            {
                continue;
            }
            let state = self.coherence.authority.lock()?;
            if state.unpublished_operand(range.clone())
                || state.raw.any_overlap(range.clone())
                || state.direct_writes.overlaps(range.clone()).next().is_some()
                || state
                    .images
                    .range((range.start & !(PAGE_SIZE - 1))..range.end)
                    .next()
                    .is_some()
            {
                continue;
            }
            drop(state);
            let Some(source) = memory
                .cpu_source_observe(range.clone(), observation)
                .map_err(mem)?
            else {
                continue;
            };
            let prior = pending
                .admitted
                .linear_stamps
                .iter()
                .rev()
                .find(|(s, _)| Arc::ptr_eq(s, input))
                .map(|(_, stamp)| stamp);
            if let Some(stamp) =
                input.capture(device, source, prior, |row| copies.push((image, row)))?
            {
                stamps.push((input.clone(), stamp));
            }
        }
        let program = (!copies.is_empty())
            .then(|| {
                device.compile_linkable(|r| {
                    for (image, row) in &copies {
                        r.copy_buffer_to_texture(&row.pixels, image, row.region, row.pitch, 0)?;
                    }
                    Ok(())
                })
            })
            .transpose()
            .map_err(fault)?;
        Ok((program, stamps))
    }
}

impl IssueInputs {
    /// All three cursors borrow the operation's authority at the same cut.
    /// Only the original row's intersection with canonical bytes is captured.
    fn prepare_holes(
        &self,
        state: &State,
        reads: &[(Arc<Pool>, Range<u64>)],
        holes: &mut Vec<(usize, Range<u64>)>,
    ) {
        let mut committed = state.raw.hole_cursor();
        let mut pending = self.writers.hole_cursor();
        for (row, (pool, range)) in reads.iter().enumerate() {
            if pool.is_direct_coherent() {
                continue;
            }
            let _ = committed.try_visit::<Infallible>(range, |gap| {
                pending.try_visit(&gap, |hole| {
                    holes.push((row, hole));
                    ControlFlow::Continue(())
                })?;
                ControlFlow::Continue(())
            });
        }
    }
}
