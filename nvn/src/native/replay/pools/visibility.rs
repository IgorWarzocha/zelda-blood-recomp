//! CPU faults publish their physical pages, not unrelated GPU-resident outputs.
use super::*;

const SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;
type Pending = (u64, Arc<Shadow>, std::ops::Range<usize>);

impl Executor {
    pub(in crate::native::replay) fn snapshot_buffer_cpu_ranges(
        &mut self,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        let mut pending = Vec::new();
        let mut selected = 0u64;
        let mut deferred = 0u64;
        for pool in self.pools.overlapping_cpu(ranges) {
            let Some(base) = pool.shadow.span.cpu_address else {
                continue;
            };
            let end = base
                .checked_add(pool.shadow.span.size)
                .ok_or(Error::Argument)?;
            let mut requested = Vec::new();
            for &(address, size) in ranges {
                let lo = base.max(address);
                let hi = end.min(address.checked_add(size).ok_or(Error::Argument)?);
                if lo < hi {
                    requested.push(
                        usize::try_from(lo - base).map_err(|_| Error::Argument)?
                            ..usize::try_from(hi - base).map_err(|_| Error::Argument)?,
                    );
                }
            }
            shadow::union(&mut requested);
            for dirty in pool.shadow.dirty_ranges()? {
                let mut kept = 0u64;
                for request in requested.iter().skip_while(|r| r.end <= dirty.start) {
                    if request.start >= dirty.end {
                        break;
                    }
                    let lo = request.start.max(dirty.start);
                    let hi = request.end.min(dirty.end);
                    if lo < hi {
                        kept += (hi - lo) as u64;
                        pending.push((pool.id, pool.shadow.clone(), lo..hi));
                    }
                }
                selected += kept;
                deferred += dirty.len() as u64 - kept;
            }
        }
        self.record_buffer_publications(pending)?;
        report(selected, deferred);
        Ok(())
    }

    /// All release scopes share the same immutable ticket size and ownership cut.
    pub(super) fn record_buffer_publications(
        &mut self,
        pending: Vec<Pending>,
    ) -> Result<(), Error> {
        let (canonical, snapshots): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .partition(|(_, shadow, _)| shadow.canonical);
        if !canonical.is_empty() {
            self.record_canonical_buffer_release(canonical)?;
        }
        let mut batch = Vec::new();
        let mut bytes = 0usize;
        for (id, shadow, range) in snapshots {
            let mut lo = range.start;
            while lo < range.end {
                let hi = range.end.min(lo.saturating_add(SNAPSHOT_BYTES));
                let size = hi - lo;
                if !batch.is_empty() && bytes + size > SNAPSHOT_BYTES {
                    self.record_buffer_snapshot(std::mem::take(&mut batch), bytes as u64)?;
                    bytes = 0;
                }
                batch.push((id, shadow.clone(), lo..hi));
                bytes += size;
                lo = hi;
            }
        }
        if !batch.is_empty() {
            self.record_buffer_snapshot(batch, bytes as u64)?;
        }
        Ok(())
    }
}

fn report(selected: u64, deferred: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static SELECTED: AtomicU64 = AtomicU64::new(0);
    static DEFERRED: AtomicU64 = AtomicU64::new(0);
    SELECTED.fetch_add(selected, Relaxed);
    DEFERRED.fetch_add(deferred, Relaxed);
    let calls = CALLS.fetch_add(1, Relaxed) + 1;
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: guarded CPU buffer consumers={calls} selected_bytes={} deferred_same_pool_bytes={}; indexed exact physical pages across aliases, unrelated GPU owners and CPU guards retained",
            SELECTED.load(Relaxed),
            DEFERRED.load(Relaxed),
        );
    }
}
