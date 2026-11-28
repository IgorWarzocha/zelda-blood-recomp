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
        observation: Option<&mut memory::CpuWriteObservation>,
    ) -> Result<(OperationInput, WordLoan<'a>, Option<PreservedInput>), InputFailure> {
        let mut staged = Staging::new(device);
        staged.trace_plan = input_trace::active().then_some(&plan.buffers.trace);
        if staged.trace_plan.is_some() {
            staged
                .trace_rows
                .lineage
                .observe(&plan.buffers.trace.lineage, program);
        }
        let reads = &plan.buffers.reads;
        let needs_loan = !reads.is_empty() || plan.aliases.has_word_selectors();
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
                        let writes: &[CpuSpan] = if preserve_raw {
                            &plan.writes
                        } else {
                            &plan.image_raw_writes
                        };
                        Wanted::select(&self.aliases, &state, writes, pending, prefix)
                    })
                    .transpose()
                    .map_err(InputFailure::Preservation)?;
                pending.prepare_holes(&state, reads, &mut staged, &mut holes);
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
            if let Some(memory) = memory.as_deref_mut() {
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
                    observation,
                )?;
            }
            Ok(preserved)
        })();
        holes.clear();
        self.coherence.capture_holes = holes;
        let preserved = admitted?;
        let counts = Some(InputCounts {
            copied: staged.copied(),
            reused: staged.reused_bytes,
            copies: staged.runs.len(),
            direct: staged.direct_bytes,
            first_write_bytes: staged.first_write_bytes,
            first_write_pages: staged.first_write_pages,
        });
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
                .blocked_destinations(plan.writes.iter().map(|write| (&write.pool, &write.range)))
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
            preserved,
        ))
    }
}

impl IssueInputs {
    /// All three cursors borrow the operation's authority at the same cut.
    /// Only the original row's intersection with canonical bytes is captured.
    fn prepare_holes(
        &self,
        state: &State,
        reads: &[(Arc<Pool>, Range<u64>)],
        staged: &mut Staging,
        holes: &mut Vec<(usize, Range<u64>)>,
    ) {
        use input_trace::Origin;
        let mut committed = state.raw.hole_cursor();
        let mut pending = self.writers.hole_cursor();
        let trace = staged.trace_plan.is_some();
        for (row, (pool, range)) in reads.iter().enumerate() {
            let mut accepted = range.start;
            let _ = committed.try_visit::<Infallible>(range, |gap| {
                if trace {
                    staged.trace(pool, accepted..gap.start, || Origin::AcceptedRawGpu);
                    accepted = gap.end;
                }
                let mut blocked = gap.start;
                pending.try_visit(&gap, |hole| {
                    if trace {
                        staged.trace(pool, blocked..hole.start, || Origin::PendingGpu);
                        blocked = hole.end;
                    }
                    holes.push((row, hole));
                    ControlFlow::Continue(())
                })?;
                if trace {
                    staged.trace(pool, blocked..gap.end, || Origin::PendingGpu);
                }
                ControlFlow::Continue(())
            });
            if trace {
                staged.trace(pool, accepted..range.end, || Origin::AcceptedRawGpu);
            }
        }
    }
}
