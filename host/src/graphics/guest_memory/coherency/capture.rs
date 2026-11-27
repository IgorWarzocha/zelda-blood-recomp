//! Capture only the CPU-owned holes. A single write-watch harvest covers a
//! contiguous source; a changed witness reopens precisely its changed pages.
use super::*;
use input_trace::Origin;
use staging::CaptureSource;
use std::ops::ControlFlow;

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

    pub(super) fn capture_prepared_holes(
        &mut self,
        space: &mut memory::AddressSpace,
        reads: &[(Arc<Pool>, Range<u64>)],
        writes: &[CpuSpan],
        holes: &mut Vec<(usize, Range<u64>)>,
        staged: &mut Staging,
        pending: &plan::IssueInputs,
    ) -> Result<(), BootFault> {
        if holes.is_empty() {
            return Ok(());
        }
        let mut observation = space.cpu_write_observation();
        let adaptive = first_write::enabled();
        if adaptive {
            self.first_write.maintain(space);
        }
        let watch = staged.trace_plan.is_some() && input_trace::watch_enabled();
        holes.drain(..).try_for_each(|(row, range)| {
            let pool = &reads[row].0;
            let eligible = adaptive && first_write::Key::eligible(pool, &range);
            let active = eligible
                .then(|| self.first_write.active(pool.serial, &range))
                .flatten();
            let promote = (eligible && active.is_none())
                .then(|| self.first_write.nomination(pool.serial, &range))
                .flatten();
            let selection = active.or(promote).and_then(|key| {
                let writer = key.writer(writes);
                (active.is_some() || !writer).then_some((key, writer))
            });
            let learn = eligible && selection.is_none();
            if watch || learn {
                observation.record_watch_counts();
            }
            let prior = staged.reused_bytes;
            let old_stamps = staged.stamps.len();
            let before = (watch && input_trace::large_watch::wanted(&range)).then(|| {
                staged
                    .trace_rows
                    .large_watch
                    .get_or_insert_with(Default::default)
                    .begin(range.clone());
            });
            if learn || before.is_some() {
                observation.record_async_watch_spans();
            }
            if let Some((key, writer)) = selection {
                self.capture_first_write(
                    space,
                    pool,
                    &range,
                    key,
                    active.is_some(),
                    writer,
                    &mut observation,
                    staged,
                    pending,
                )?;
            } else {
                self.capture_gap(
                    space,
                    pool,
                    range.clone(),
                    false,
                    &mut observation,
                    staged,
                    Some(pending),
                )?;
            }
            let scans = if learn || before.is_some() {
                observation.take_async_watch_spans()
            } else {
                Default::default()
            };
            let counts = observation.take_watch_counts();
            if learn && let Some(counts) = counts.as_ref() {
                self.first_write.observe(
                    pool.serial,
                    &range,
                    &staged.stamps,
                    old_stamps,
                    writes,
                    &scans,
                    counts.async_pages,
                    counts.async_ns,
                );
            }
            if watch
                && let Some(counts) = counts
                && (counts.async_spans != 0 || counts.sync_spans != 0)
            {
                staged.trace_rows.watch(pool.serial, counts);
                if before.is_some()
                    && let Some(measurement) = &mut staged.trace_rows.large_watch
                    && let Some(plan) = staged.trace_plan
                {
                    measurement.finish(
                        plan,
                        pool,
                        counts,
                        scans,
                        staged.reused_bytes - prior,
                        &staged.stamps[old_stamps..],
                    );
                }
            } else if before.is_some()
                && let Some(measurement) = &mut staged.trace_rows.large_watch
            {
                measurement.clear();
            }
            Ok(())
        })
    }

    fn capture_first_write(
        &mut self,
        space: &mut memory::AddressSpace,
        pool: &Arc<Pool>,
        input: &Range<u64>,
        key: first_write::Key,
        reuse: bool,
        writer: bool,
        observation: &mut CpuWriteObservation,
        staged: &mut Staging,
        pending: &plan::IssueInputs,
    ) -> Result<(), BootFault> {
        let watched = key.range();
        // Preserve first faults before the selected interior watch.
        self.capture_gap(
            space,
            pool,
            input.start..watched.start,
            false,
            observation,
            staged,
            Some(pending),
        )?;
        let handled = if reuse {
            if !writer
                && let Some(stamp) =
                    self.sources
                        .exact_seed(pending.sources(), pool.serial, &watched)
                && let Some(source) = space.reuse_cpu_source_first_write(&watched, stamp)
            {
                let bytes = watched.end - watched.start;
                staged.reused_bytes += bytes;
                staged.first_write_bytes += bytes;
                staged.first_write_pages += key.pages();
                trace_reuse(staged, pool, source, watched.clone(), Some(stamp));
                self.first_write.lent(key);
                true
            } else {
                self.first_write.abandon(
                    space,
                    key,
                    if writer {
                        "writer-overlap"
                    } else {
                        "revoked-or-shadowed"
                    },
                );
                false
            }
        } else if let Some((lease, capture_ns)) =
            staged.promote_seed(space, pool, watched.clone())?
        {
            self.first_write.admitted(key, lease, capture_ns);
            true
        } else {
            self.first_write.declined(key);
            false
        };
        if !handled {
            self.capture_gap(
                space,
                pool,
                watched.clone(),
                false,
                observation,
                staged,
                Some(pending),
            )?;
        }
        self.capture_gap(
            space,
            pool,
            watched.end..input.end,
            false,
            observation,
            staged,
            Some(pending),
        )?;
        Ok(())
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
        if let Some(measurement) = &mut staged.trace_rows.large_watch {
            measurement.mapping(&range, || source.diagnostic_mapping(range.start));
        }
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

/// The active input cut is checked under one Authority loan. SharedSpace
/// remains held until the caller uses these exact CPU holes.
pub(super) fn prepare_holes(
    state: &authority::State,
    reads: &[(Arc<Pool>, Range<u64>)],
    pending: &plan::IssueInputs,
    staged: &mut Staging,
    holes: &mut Vec<(usize, Range<u64>)>,
) {
    let trace = staged.trace_plan.is_some();
    for (row, (pool, range)) in reads.iter().enumerate() {
        let mut accepted = range.start;
        for gap in state.raw.holes(range) {
            if trace {
                staged.trace(pool, accepted..gap.start, || Origin::AcceptedRawGpu);
                accepted = gap.end;
            }
            let mut blocked = gap.start;
            let _ = pending.visit_holes::<std::convert::Infallible>(&gap, |hole| {
                if trace {
                    staged.trace(pool, blocked..hole.start, || Origin::PendingGpu);
                    blocked = hole.end;
                }
                holes.push((row, hole));
                ControlFlow::Continue(())
            });
            if trace {
                staged.trace(pool, blocked..gap.end, || Origin::PendingGpu);
            }
        }
        if trace {
            staged.trace(pool, accepted..range.end, || Origin::AcceptedRawGpu);
        }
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
