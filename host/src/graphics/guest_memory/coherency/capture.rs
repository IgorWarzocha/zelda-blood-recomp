//! Capture only the CPU-owned holes. A single write-watch harvest covers a
//! contiguous source; a changed witness reopens precisely its changed pages.
use super::*;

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

    pub(super) fn capture_pending(
        &self,
        space: &mut memory::AddressSpace,
        pool: &Arc<Pool>,
        range: Range<u64>,
        observation: &mut CpuWriteObservation,
        staged: &mut Staging,
        pending: &plan::IssueInputs,
    ) -> Result<(), BootFault> {
        if pool.source.is_none() {
            return Ok(());
        }
        let gaps = self.authority.lock()?.raw.gaps(range);
        for gap in gaps {
            for hole in pending.gaps(gap) {
                self.capture_gap(space, pool, hole, false, observation, staged, Some(pending))?;
            }
        }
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
        let bytes = range.end - range.start;
        let key = (pool.serial, range.start, bytes);
        let old = if force {
            None
        } else if let Some(stamp) = pending.and_then(|pending| pending.stamp(&key)) {
            stamp.as_ref()
        } else {
            self.stamps.get(&key)
        };
        if let Some(stamp) = old
            && space
                .cpu_source_unchanged_observed(stamp, observation)
                .map_err(mem)?
        {
            staged.reused_bytes += bytes;
            return Ok(());
        }
        let at = GuestAddr::new(range.start);
        let next = space
            .cpu_source_stamp_observed(at, bytes, observation)
            .map_err(mem)?
            .map(Arc::new);
        if next.is_none()
            && let Some(mid) = split(&range)
        {
            // A range can cross memory mappings. Only its representable
            // children can have a source witness; unreadable bytes still fault.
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
        if let Some(stamp) = old {
            Self::changed(
                space,
                pool,
                range,
                stamp,
                next.as_ref(),
                observation,
                staged,
            )?;
        } else {
            staged.capture(space, pool, range, next.as_ref())?;
        }
        staged.stamps.push((key, next));
        Ok(())
    }

    fn changed(
        space: &mut memory::AddressSpace,
        pool: &Arc<Pool>,
        range: Range<u64>,
        original: &CpuSourceStamp,
        captured: Option<&Arc<CpuSourceStamp>>,
        observation: &mut CpuWriteObservation,
        staged: &mut Staging,
    ) -> Result<(), BootFault> {
        if let Some(mid) = split(&range) {
            for part in [range.start..mid, mid..range.end] {
                let bytes = part.end - part.start;
                if space
                    .cpu_source_unchanged_range_observed(
                        original,
                        GuestAddr::new(part.start),
                        bytes,
                        observation,
                    )
                    .map_err(mem)?
                {
                    staged.reused_bytes += bytes;
                } else {
                    Self::changed(space, pool, part, original, captured, observation, staged)?;
                }
            }
        } else {
            staged.capture(space, pool, range, captured)?;
        }
        Ok(())
    }
}

fn split(range: &Range<u64>) -> Option<u64> {
    let first = range.start / PAGE_SIZE;
    let last = (range.end - 1) / PAGE_SIZE;
    (last > first).then(|| (first + (last - first).div_ceil(2)) * PAGE_SIZE)
}
