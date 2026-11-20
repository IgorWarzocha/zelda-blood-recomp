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
        for gap in self.raw.gaps(range) {
            self.capture_gap(space, pool, gap, force, observation, staged)?;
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
    ) -> Result<(), BootFault> {
        let bytes = range.end - range.start;
        let key = (pool.serial, range.start, bytes);
        let old = self.stamps.get(&key).filter(|_| !force);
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
            .map_err(mem)?;
        if next.is_none()
            && let Some(mid) = split(&range)
        {
            // A range can cross memory mappings. Only its representable
            // children can have a source witness; unreadable bytes still fault.
            self.capture_gap(space, pool, range.start..mid, force, observation, staged)?;
            return self.capture_gap(space, pool, mid..range.end, force, observation, staged);
        }
        if let Some(stamp) = old {
            Self::changed(space, pool, range, stamp, observation, staged)?;
        } else {
            space
                .canonical_read_append(at, length(bytes)?, staged.append(pool, range.start))
                .map_err(mem)?;
        }
        staged.stamps.push((key, next));
        Ok(())
    }

    fn changed(
        space: &mut memory::AddressSpace,
        pool: &Arc<Pool>,
        range: Range<u64>,
        original: &CpuSourceStamp,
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
                    Self::changed(space, pool, part, original, observation, staged)?;
                }
            }
        } else {
            space
                .canonical_read_append(
                    GuestAddr::new(range.start),
                    length(range.end - range.start)?,
                    staged.append(pool, range.start),
                )
                .map_err(mem)?;
        }
        Ok(())
    }
}

fn split(range: &Range<u64>) -> Option<u64> {
    let first = range.start / PAGE_SIZE;
    let last = (range.end - 1) / PAGE_SIZE;
    (last > first).then(|| (first + (last - first).div_ceil(2)) * PAGE_SIZE)
}
