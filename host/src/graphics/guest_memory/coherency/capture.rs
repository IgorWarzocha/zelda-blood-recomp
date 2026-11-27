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
        let first_write = first_write::enabled();
        let watch = staged.trace_plan.is_some() && input_trace::watch_enabled();
        if watch {
            observation.record_watch_counts();
        }
        holes.drain(..).try_for_each(|(row, range)| {
            let pool = &reads[row].0;
            let key = if first_write && self.first_write.can_check() {
                first_write::Key::select(pool, &range)
            } else {
                None
            };
            if let Some(key) = key {
                if self.first_write.nominated(key) {
                    if let Some(stamp) =
                        self.sources
                            .exact_seed(pending.sources(), pool.serial, &range)
                        && let Some(source) = space.reuse_cpu_source_first_write(&range, stamp)
                    {
                        let bytes = range.end - range.start;
                        staged.reused_bytes += bytes;
                        staged.first_write_bytes += bytes;
                        staged.first_write_pages += key.pages();
                        trace_reuse(staged, pool, source, range, Some(stamp));
                        return Ok(());
                    }
                    self.first_write = first_write::Trial::Stopped;
                    eprintln!(
                        "nvn: raw seed first-write trial pool={} result=ordinary-fallback",
                        pool.serial,
                    );
                    platform::frame_trace::event(
                        "nvn_raw_seed_trial",
                        format_args!("pool={} result=revoked-or-shadowed", pool.serial),
                    );
                } else if self.first_write.try_promote(key)
                    && !writes
                        .iter()
                        .any(|write| write.range.start < range.end && range.start < write.range.end)
                    && staged.promote_seed(space, pool, range.clone())?
                {
                    self.first_write = first_write::Trial::Promoted(key);
                    return Ok(());
                }
            }
            let prior = staged.reused_bytes;
            let before = (watch && input_trace::large_watch::wanted(&range)).then(|| {
                observation.record_async_watch_spans();
                staged
                    .trace_rows
                    .large_watch
                    .get_or_insert_with(Default::default)
                    .begin(range.clone());
                (prior, staged.stamps.len())
            });
            let bytes = range.end - range.start;
            self.capture_gap(
                space,
                pool,
                range,
                false,
                &mut observation,
                staged,
                Some(pending),
            )?;
            if let Some(key) = key {
                self.first_write
                    .observe(key, staged.reused_bytes - prior == bytes);
            }
            let scans = if before.is_some() {
                observation.take_async_watch_spans()
            } else {
                Default::default()
            };
            if watch
                && let Some(counts) = observation.take_watch_counts()
                && (counts.async_spans != 0 || counts.sync_spans != 0)
            {
                staged.trace_rows.watch(pool.serial, counts);
                if let Some((old_reused, old_stamps)) = before
                    && let Some(measurement) = &mut staged.trace_rows.large_watch
                    && let Some(plan) = staged.trace_plan
                {
                    measurement.finish(
                        plan,
                        pool,
                        counts,
                        scans,
                        staged.reused_bytes - old_reused,
                        staged.stamps.len() - old_stamps,
                        staged
                            .stamps
                            .get(old_stamps)
                            .map(|(_, range, _)| range.clone()),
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
            for hole in pending.holes(&gap) {
                if trace {
                    staged.trace(pool, blocked..hole.start, || Origin::PendingGpu);
                    blocked = hole.end;
                }
                holes.push((row, hole));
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
