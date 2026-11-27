//! Capture only the CPU-owned holes. A single write-watch harvest covers a
//! contiguous source; a changed witness reopens precisely its changed pages.
use super::*;
use input_trace::Origin;
use staging::CaptureSource;

impl Coherence {
    pub(super) fn capture(
        &self,
        space: &mut memory::AddressSpace,
        pool: &Arc<Pool>,
        range: Range<u64>,
        force: bool,
        observation: &mut CpuWriteObservation,
        staged: &mut Staging,
    ) -> Result<(), BootFault> {
        let Some(base) = pool.source else {
            return Ok(());
        };
        debug_assert_eq!(base, pool.address);
        let gaps: Vec<_> = self.authority.lock()?.raw.gaps(range);
        for gap in gaps {
            self.capture_gap(space, pool, gap, force, observation, staged, None)?;
        }
        Ok(())
    }

    pub(super) fn capture_ordered_inputs(
        &mut self,
        space: &mut memory::AddressSpace,
        reads: &[(Arc<Pool>, Range<u64>)],
        staged: &mut Staging,
        pending: &plan::IssueInputs,
    ) -> Result<(), BootFault> {
        if reads.is_empty() {
            return Ok(());
        }
        let trace = staged.trace_plan.is_some();
        {
            // The issuer owns SDK state and SharedSpace for this operation.
            // A detached publication cannot revoke these exclusions while
            // SharedSpace is borrowed. Do not hold Authority during reads.
            let state = self.authority.lock()?;
            for (row, (pool, range)) in reads.iter().enumerate() {
                let mut accepted = range.start;
                for gap in state.raw.holes(range) {
                    if trace {
                        staged.trace(pool, accepted..gap.start, || Origin::AcceptedRawGpu);
                        accepted = gap.end;
                    }
                    let mut blocked = gap.start;
                    for hole in pending.holes(&gap) {
                        if trace {
                            staged.trace(pool, blocked..hole.start, || Origin::PendingGpu);
                            blocked = hole.end;
                        }
                        self.capture_holes.push((row, hole));
                    }
                    if trace {
                        staged.trace(pool, blocked..gap.end, || Origin::PendingGpu);
                    }
                }
                if trace {
                    staged.trace(pool, accepted..range.end, || Origin::AcceptedRawGpu);
                }
            }
        }
        if self.capture_holes.is_empty() {
            return Ok(());
        }
        let mut holes = std::mem::take(&mut self.capture_holes);
        let mut observation = space.cpu_write_observation();
        let result = holes.drain(..).try_for_each(|(row, range)| {
            self.capture_gap(
                space,
                &reads[row].0,
                range,
                false,
                &mut observation,
                staged,
                Some(pending),
            )
        });
        self.capture_holes = holes;
        result
    }

    fn capture_gap(
        &self,
        space: &mut memory::AddressSpace,
        pool: &Arc<Pool>,
        range: Range<u64>,
        force: bool,
        observation: &mut CpuWriteObservation,
        staged: &mut Staging,
        pending: Option<&plan::IssueInputs>,
    ) -> Result<(), BootFault> {
        if range.is_empty() {
            return Ok(());
        }
        let Some(source) = space
            .cpu_source_observe(range.clone(), observation)
            .map_err(mem)?
        else {
            // Cross-mapping or untracked coverage keeps the checked,
            // left-to-right path and the first unreadable-byte fault.
            if let Some(mid) = split(&range) {
                self.capture_gap(
                    space,
                    pool,
                    range.start..mid,
                    force,
                    observation,
                    staged,
                    pending,
                )?;
                return self.capture_gap(
                    space,
                    pool,
                    mid..range.end,
                    force,
                    observation,
                    staged,
                    pending,
                );
            }
            staged.capture(CaptureSource::Canonical(space), pool, range.clone(), None)?;
            staged.trace(pool, range.clone(), || Origin::CanonicalCopy);
            staged.stamps.push((pool.serial, range, None));
            return Ok(());
        };
        let mut capture = |part, old: Option<&Arc<CpuSourceStamp>>| {
            Self::capture_source(source, pool, part, old.map(Arc::as_ref), staged)
        };
        if force {
            return capture(range, None);
        }
        self.sources.visit(
            pending.map(plan::IssueInputs::sources),
            pool.serial,
            range,
            capture,
        )
    }

    fn capture_source(
        source: memory::CpuSourceBytes<'_>,
        pool: &Arc<Pool>,
        range: Range<u64>,
        old: Option<&CpuSourceStamp>,
        staged: &mut Staging,
    ) -> Result<(), BootFault> {
        let bytes = range.end - range.start;
        match source.changes(range.clone(), old) {
            memory::CpuSourceChanges::Unchanged => {
                staged.reused_bytes += bytes;
                trace_reuse(staged, pool, source, range, old);
            }
            memory::CpuSourceChanges::Whole(stamp) => {
                let stamp = Arc::new(stamp);
                staged.capture(
                    CaptureSource::Admitted(source),
                    pool,
                    range.clone(),
                    Some(&stamp),
                )?;
                staged.trace(pool, range.clone(), || Origin::Copied {
                    mapping: source.diagnostic_mapping(range.start),
                    stamp: stamp.diagnostic_epochs(),
                });
                staged.stamps.push((pool.serial, range, Some(stamp)));
            }
            memory::CpuSourceChanges::Partial { stamp, ranges } => {
                let stamp = Arc::new(stamp);
                let mut reused = bytes;
                let mut cursor = range.start;
                for run in ranges {
                    reused -= run.end - run.start;
                    staged.capture(
                        CaptureSource::Admitted(source),
                        pool,
                        run.clone(),
                        Some(&stamp),
                    )?;
                    trace_reuse(staged, pool, source, cursor..run.start, old);
                    staged.trace(pool, run.clone(), || Origin::Copied {
                        mapping: source.diagnostic_mapping(run.start),
                        stamp: stamp.diagnostic_epochs(),
                    });
                    cursor = run.end;
                    staged.stamps.push((pool.serial, run, Some(stamp.clone())));
                }
                trace_reuse(staged, pool, source, cursor..range.end, old);
                staged.reused_bytes += reused;
            }
        }
        Ok(())
    }
}

fn trace_reuse(
    staged: &mut Staging,
    pool: &Pool,
    source: memory::CpuSourceBytes<'_>,
    range: Range<u64>,
    old: Option<&CpuSourceStamp>,
) {
    let at = range.start;
    staged.trace(pool, range, || Origin::StampReuse {
        mapping: source.diagnostic_mapping(at),
        stamp: old
            .expect("source reuse always retains the original stamp")
            .diagnostic_epochs(),
    });
}

fn split(range: &Range<u64>) -> Option<u64> {
    let first = range.start / PAGE_SIZE;
    let last = (range.end - 1) / PAGE_SIZE;
    (last > first).then(|| (first + (last - first).div_ceil(2)) * PAGE_SIZE)
}
