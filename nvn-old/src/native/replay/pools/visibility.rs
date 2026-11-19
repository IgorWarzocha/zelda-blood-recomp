//! CPU faults publish their physical pages, not unrelated GPU-resident outputs.
use super::*;
use crate::native::DeviceSession;
use crate::native::virtual_pool::Span;

const SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;
type Pending = (u64, Arc<Shadow>, std::ops::Range<usize>);

impl Executor {
    pub(in crate::native::replay) fn snapshot_buffer_writes(
        &mut self,
        runtime: &DeviceSession,
        include_device_only: bool,
    ) -> Result<(), Error> {
        let first = self.cpu_buffer_reads.first();
        let one_owner = first.is_none_or(|first| {
            self.cpu_buffer_reads
                .iter()
                .all(|span| span.serial == first.serial)
        });
        // Every mapped Shadow pins this Runtime's AddressSpace;
        // physical-only storage has no CPU-addressable Shadow. Under the
        // active guard only the original requests select resident writers.
        let guarded = !include_device_only
            && runtime
                .shared
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_guard()
                .is_some_and(|guard| guard.is_active());
        let mut pending = Vec::new();
        if guarded && one_owner {
            self.memory.pools.ensure_healthy(runtime)?;
            let owner = first.and_then(|span| self.memory.pools.get(&span.serial));
            if let Some(pool) = owner {
                select_requested_backing(pool, &self.cpu_buffer_reads, &mut pending)?;
            }
            if exact_prefix_diagnostics() {
                let visited = usize::from(owner.is_some());
                let reports = self.open.reports.len()
                    + self
                        .open
                        .accepted
                        .counters
                        .iter()
                        .map(|segment| segment.reports.len())
                        .sum::<usize>();
                report_exact_prefix(
                    visited,
                    self.memory.pools.len() - visited,
                    reports,
                    pending.len(),
                );
            }
        } else {
            // Lifecycle-wide releases include device-only writers. Unguarded
            // native CPU access still needs eager mapped publication. Keep
            // the registry order for several explicitly selected backings:
            // distinct buffers can target overlapping canonical CPU aliases.
            for pool in self.memory.pools.values() {
                if !include_device_only && (guarded || pool.shadow.span.cpu_address.is_none()) {
                    select_requested_backing(pool, &self.cpu_buffer_reads, &mut pending)?;
                } else {
                    for range in pool.shadow.dirty_ranges()? {
                        pending.push((pool.id, pool.shadow.clone(), range));
                    }
                }
            }
        }
        self.record_buffer_publications(runtime, pending)
    }

    pub(in crate::native::replay) fn snapshot_buffer_cpu_ranges(
        &mut self,
        runtime: &DeviceSession,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        let (pending, selected) = self
            .select_buffer_cpu_ranges(ranges, None)?
            .ok_or(Error::Argument)?;
        self.record_buffer_publications(runtime, pending)?;
        report(selected);
        Ok(())
    }

    pub(in crate::native::replay) fn snapshot_joined_visibility(
        &mut self,
        runtime: &DeviceSession,
        ranges: &[(u64, u64)],
        tail: vk::Recorded,
    ) -> Result<u64, Error> {
        self.memory.pools.ensure_healthy(runtime)?;
        let Some((pending, bytes)) = self.select_buffer_cpu_ranges(ranges, Some(tail))? else {
            return Ok(0);
        };
        // Alias amplification must not turn an opportunistic append into
        // several snapshots. Reject before recording any part of the copy.
        if bytes == 0 || bytes > 256 * 1024 {
            return Ok(0);
        }
        self.record_buffer_snapshot(runtime, pending, bytes)?;
        report(bytes);
        Ok(bytes)
    }

    fn select_buffer_cpu_ranges(
        &self,
        ranges: &[(u64, u64)],
        tail: Option<vk::Recorded>,
    ) -> Result<Option<(Vec<Pending>, u64)>, Error> {
        let mut pending = Vec::new();
        let mut selected = 0u64;
        for pool in self.memory.pools.overlapping_cpu(ranges) {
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
            let dirty = if let Some(tail) = tail {
                let Some(dirty) = pool.shadow.joinable_dirty_ranges(&requested, tail)? else {
                    return Ok(None);
                };
                dirty
            } else {
                pool.shadow.dirty_ranges_in(&requested)?
            };
            for range in dirty {
                selected = selected.saturating_add(range.len() as u64);
                pending.push((pool.id, pool.shadow.clone(), range));
            }
        }
        Ok(Some((pending, selected)))
    }

    /// All release scopes share the same immutable ticket size and ownership cut.
    pub(super) fn record_buffer_publications(
        &mut self,
        runtime: &DeviceSession,
        pending: Vec<Pending>,
    ) -> Result<(), Error> {
        let mut batch = Vec::new();
        let mut bytes = 0usize;
        for (id, shadow, range) in pending {
            let mut lo = range.start;
            while lo < range.end {
                let hi = range.end.min(lo.saturating_add(SNAPSHOT_BYTES));
                let size = hi - lo;
                if !batch.is_empty() && bytes + size > SNAPSHOT_BYTES {
                    self.record_buffer_snapshot(runtime, std::mem::take(&mut batch), bytes as u64)?;
                    bytes = 0;
                }
                batch.push((id, shadow.clone(), lo..hi));
                bytes += size;
                lo = hi;
            }
        }
        if !batch.is_empty() {
            self.record_buffer_snapshot(runtime, batch, bytes as u64)?;
        }
        Ok(())
    }
}

fn select_requested_backing(
    pool: &Pool,
    spans: &[Span],
    pending: &mut Vec<Pending>,
) -> Result<(), Error> {
    let mut requested = Vec::new();
    for span in spans
        .iter()
        .filter(|span| span.serial == pool.shadow.span.serial)
    {
        let start = usize::try_from(span.offset).map_err(|_| Error::Argument)?;
        let end = usize::try_from(span.offset.checked_add(span.size).ok_or(Error::Argument)?)
            .map_err(|_| Error::Argument)?;
        requested.push(start..end);
    }
    shadow::union(&mut requested);
    for range in pool.shadow.dirty_ranges_in(&requested)? {
        pending.push((pool.id, pool.shadow.clone(), range));
    }
    Ok(())
}

fn exact_prefix_diagnostics() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var("ZELDA_NATIVE_ADMISSION_DIAGNOSTICS").as_deref() == Ok("1"))
}

fn report_exact_prefix(visited: usize, omitted: usize, reports: usize, buffer_ranges: usize) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CUTS: AtomicU64 = AtomicU64::new(0);
    static VISITED: AtomicU64 = AtomicU64::new(0);
    static OMITTED: AtomicU64 = AtomicU64::new(0);
    static REPORT_CUTS: AtomicU64 = AtomicU64::new(0);
    static REPORTS: AtomicU64 = AtomicU64::new(0);
    static RANGES: AtomicU64 = AtomicU64::new(0);
    if visited > 0 {
        VISITED.fetch_add(visited as u64, Relaxed);
    }
    if omitted > 0 {
        OMITTED.fetch_add(omitted as u64, Relaxed);
    }
    if reports > 0 {
        REPORT_CUTS.fetch_add(1, Relaxed);
        REPORTS.fetch_add(reports as u64, Relaxed);
    }
    if buffer_ranges > 0 {
        RANGES.fetch_add(buffer_ranges as u64, Relaxed);
    }
    let cuts = CUTS.fetch_add(1, Relaxed) + 1;
    if cuts.is_power_of_two() {
        eprintln!(
            "nvn: exact guarded buffer cuts={cuts} owner_visits={} omitted_owner_visits={} report_cuts={} retained_reports={} selected_ranges={}; image and counter publication unchanged",
            VISITED.load(Relaxed),
            OMITTED.load(Relaxed),
            REPORT_CUTS.load(Relaxed),
            REPORTS.load(Relaxed),
            RANGES.load(Relaxed),
        );
    }
}

fn report(selected: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static SELECTED: AtomicU64 = AtomicU64::new(0);
    SELECTED.fetch_add(selected, Relaxed);
    let calls = CALLS.fetch_add(1, Relaxed) + 1;
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: guarded CPU buffer consumers={calls} selected_bytes={}; indexed exact requested writer intersections across aliases, unrelated dirty bytes not enumerated; GPU owners and CPU guards retained",
            SELECTED.load(Relaxed),
        );
    }
}
