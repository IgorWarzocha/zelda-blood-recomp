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
        let planes = self.sources.planes(None, pool.serial);
        for gap in gaps {
            Self::capture_gap_with_planes(space, pool, gap, force, observation, staged, planes)?;
        }
        Ok(())
    }

    pub(super) fn capture_prepared_holes(
        &mut self,
        space: &mut memory::AddressSpace,
        reads: &[(Arc<Pool>, Range<u64>)],
        _writes: &[CpuSpan],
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
        let Self { sources, .. } = self;
        let pending_sources = pending.sources();
        let mut cached_planes: Option<(u64, sources::PoolPlanes<'_>)> = None;
        holes.drain(..).try_for_each(|(row, range)| {
            let pool = &reads[row].0;
            let planes = match cached_planes {
                Some((serial, planes)) if serial == pool.serial => planes,
                _ => {
                    let planes = sources.planes(Some(pending_sources), pool.serial);
                    cached_planes = Some((pool.serial, planes));
                    planes
                }
            };
            Self::capture_gap_with_planes(space, pool, range, false, observation, staged, planes)
        })
    }

    fn capture_gap_with_planes(
        space: &mut memory::AddressSpace,
        pool: &Arc<Pool>,
        range: Range<u64>,
        force: bool,
        observation: &mut CpuWriteObservation,
        staged: &mut Staging,
        planes: sources::PoolPlanes<'_>,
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
                Self::capture_gap_with_planes(
                    space,
                    pool,
                    range.start..mid,
                    force,
                    observation,
                    staged,
                    planes,
                )?;
                return Self::capture_gap_with_planes(
                    space,
                    pool,
                    mid..range.end,
                    force,
                    observation,
                    staged,
                    planes,
                );
            }
            staged.capture(CaptureSource::Canonical(space), pool, range.clone(), None)?;
            staged.stamps.push((pool.serial, range, None));
            return Ok(());
        };
        let mut capture = |part, old: Option<(&sources::Witness, bool)>| {
            Self::capture_source(source, pool, part, old, staged)
        };
        if force {
            return capture(range, None);
        }
        planes.visit(range, capture)
    }

    fn capture_source(
        source: memory::CpuSourceBytes<'_>,
        pool: &Arc<Pool>,
        range: Range<u64>,
        old: Option<(&sources::Witness, bool)>,
        staged: &mut Staging,
    ) -> Result<(), BootFault> {
        let bytes = range.end - range.start;
        let (stamp, verified) =
            match old.and_then(|(w, whole)| Some((w.stamp.as_deref()?, w, whole))) {
                Some((stamp, w, whole)) => (
                    Some(stamp),
                    Some((&w.verified_native, &w.verified_canonical, whole)),
                ),
                None => (None, None),
            };
        match source.changes_with_clocks(range.clone(), stamp, verified) {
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
