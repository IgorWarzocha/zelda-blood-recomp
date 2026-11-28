//! Capture only the CPU-owned holes. A single write-watch harvest covers a
//! contiguous source; a changed witness reopens precisely its changed pages.
use super::*;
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
        shared_observation: Option<&mut CpuWriteObservation>,
    ) -> Result<(), BootFault> {
        if holes.is_empty() {
            return Ok(());
        }
        let mut local_observation = shared_observation
            .is_none()
            .then(|| space.cpu_write_observation());
        let observation = match shared_observation {
            Some(observation) => observation,
            None => local_observation.as_mut().unwrap(),
        };
        let adaptive = first_write::enabled();
        if adaptive {
            self.first_write.maintain(space);
        }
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
            if learn {
                observation.record_watch_counts();
                observation.record_async_watch_spans();
            }
            let old_stamps = staged.stamps.len();
            if let Some((key, writer)) = selection {
                self.capture_first_write(
                    space,
                    pool,
                    &range,
                    key,
                    active.is_some(),
                    writer,
                    observation,
                    staged,
                    pending,
                )?;
            } else {
                self.capture_gap(
                    space,
                    pool,
                    range.clone(),
                    false,
                    observation,
                    staged,
                    Some(pending),
                )?;
            }
            if learn {
                let scans = observation.take_async_watch_spans();
                if let Some(counts) = observation.take_watch_counts() {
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
                && space
                    .reuse_cpu_source_first_write(&watched, stamp)
                    .is_some()
            {
                let bytes = watched.end - watched.start;
                staged.reused_bytes += bytes;
                staged.first_write_bytes += bytes;
                staged.first_write_pages += key.pages();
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
            }
            memory::CpuSourceChanges::Whole(stamp) => {
                let stamp = Arc::new(stamp);
                staged.capture(
                    CaptureSource::Admitted(source),
                    pool,
                    range.clone(),
                    Some(&stamp),
                )?;
                staged.stamps.push((pool.serial, range, Some(stamp)));
            }
            memory::CpuSourceChanges::Partial { stamp, ranges } => {
                let stamp = Arc::new(stamp);
                let mut reused = bytes;
                for run in ranges {
                    reused -= run.end - run.start;
                    staged.capture(
                        CaptureSource::Admitted(source),
                        pool,
                        run.clone(),
                        Some(&stamp),
                    )?;
                    staged.stamps.push((pool.serial, run, Some(stamp.clone())));
                }
                staged.reused_bytes += reused;
            }
        }
        Ok(())
    }
}

fn split(range: &Range<u64>) -> Option<u64> {
    let first = range.start / PAGE_SIZE;
    let last = (range.end - 1) / PAGE_SIZE;
    (last > first).then(|| (first + (last - first).div_ceil(2)) * PAGE_SIZE)
}
