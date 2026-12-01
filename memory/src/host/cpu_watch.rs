use super::{Fail, HostMap, Mapping};
use crate::PAGE_SIZE;
use std::sync::Arc;
mod checkpoint;
mod epochs;
mod generation;
mod receipts;
mod source;
pub use checkpoint::CpuWriteCheckpoint;
pub(super) use epochs::PageEpochs;
pub(crate) use generation::ReadGeneration;
pub(in crate::host) use generation::{GenerationMapping, Retirements};
pub(super) use source::CanonicalEpochs;
pub use source::{
    CpuSourceBytes, CpuSourceChanges, CpuSourceLease, CpuSourceStamp, CpuSourceStatus,
};

/// Page-level observation, not a lock or permission to defer CPU visibility.
/// Native stores after the observation can still race a consumer.
#[derive(Clone)]
pub struct CpuWriteStamp {
    identity: Arc<()>,
    addr: u64,
    len: u64,
    clock: u64,
}

/// First-touch native-store observations within a caller-owned source period.
/// This is not a freshness check against native stores after a page's scan.
/// Start a new period at every CPU publication or ownership boundary.
#[derive(Default)]
pub struct CpuWriteObservation {
    mappings: Vec<ObservedMapping>,
    watch: WatchCapture,
    watch_active: bool,
    last_hit: Option<LastHit>,
}

#[derive(Clone, Copy)]
struct LastHit {
    map_index: usize,
    identity_ptr: usize,
    topology: u64,
    covered_lo: u64,
    covered_hi: u64,
}

/// Diagnostic counts from the real first-touch harvest. Pages are
/// observation occurrences, not unique backing or store counts.
#[derive(Clone, Copy, Default)]
pub struct CpuWatchCounts {
    pub async_spans: u64,
    pub async_pages: u64,
    pub async_dirty_pages: u64,
    pub async_ns: u64,
    pub sync_spans: u64,
    pub sync_pages: u64,
    pub sync_dirty_pages: u64,
}

/// One actual first-touch async harvest. Mapping identity is valid during the
/// captured process, and the span is not widened to the enclosing CPU input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuAsyncWatchSpan {
    pub start: u64,
    pub end: u64,
    pub mapping: usize,
    pub map_base: u64,
    pub shared: bool,
}

#[derive(Default)]
pub(super) struct WatchCapture {
    pub(super) counts: CpuWatchCounts,
    pub(super) geometry: Option<[Option<CpuAsyncWatchSpan>; 2]>,
}

impl WatchCapture {
    pub(super) fn async_span(&mut self, start: u64, end: u64, mapping: Option<(usize, u64, bool)>) {
        if let Some(geometry) = &mut self.geometry
            && let Some((mapping, map_base, shared)) = mapping
            && let Some(slot) = geometry.get_mut(self.counts.async_spans as usize)
        {
            *slot = Some(CpuAsyncWatchSpan {
                start,
                end,
                mapping,
                map_base,
                shared,
            });
        }
        self.counts.async_spans += 1;
        self.counts.async_pages += (end - start) / PAGE_SIZE;
    }
}

impl CpuWatchCounts {
    pub fn add(&mut self, other: Self) {
        self.async_spans += other.async_spans;
        self.async_pages += other.async_pages;
        self.async_dirty_pages += other.async_dirty_pages;
        self.async_ns += other.async_ns;
        self.sync_spans += other.sync_spans;
        self.sync_pages += other.sync_pages;
        self.sync_dirty_pages += other.sync_dirty_pages;
    }
}

impl CpuWriteObservation {
    pub fn record_watch_counts(&mut self) {
        if !self.watch_active {
            self.watch = WatchCapture::default();
            self.watch_active = true;
        }
    }

    pub fn take_watch_counts(&mut self) -> Option<CpuWatchCounts> {
        if !self.watch_active {
            return None;
        }
        self.watch_active = false;
        Some(std::mem::take(&mut self.watch).counts)
    }

    pub fn record_async_watch_spans(&mut self) {
        if self.watch_active {
            self.watch.geometry = Some([None; 2]);
        }
    }

    pub fn take_async_watch_spans(&mut self) -> [Option<CpuAsyncWatchSpan>; 2] {
        if self.watch_active {
            self.watch.geometry.take().unwrap_or_default()
        } else {
            Default::default()
        }
    }
}

struct ObservedMapping {
    identity: Arc<()>,
    topology: u64,
    covered: Vec<(u64, u64)>,
}

struct ObservedSpan<'a> {
    mapping: &'a Mapping,
    addr: u64,
    len: u64,
}

impl ObservedSpan<'_> {
    fn stamp(&self, clock: u64) -> CpuWriteStamp {
        CpuWriteStamp {
            identity: self.mapping.identity.clone(),
            addr: self.addr,
            len: self.len,
            clock,
        }
    }
}

impl Mapping {
    pub(super) fn change_cpu_topology(&mut self) {
        self.observation_topology = self
            .observation_topology
            .checked_add(1)
            .expect("CPU observation topology exhausted");
    }

    pub(super) fn cpu_written(&mut self, page: usize) {
        self.cpu_written_range(page, 1);
    }

    pub(super) fn cpu_written_range(&mut self, first: usize, count: usize) {
        if self.native {
            self.cpu_epochs.written_range(first, count);
            self.source_epochs.written_range(first, count);
        }
    }

    pub(super) fn set_dirty(&mut self, first: usize, count: usize, dirty: bool) {
        if !self.watch {
            return;
        }
        let mut page = first;
        let mut left = count;
        while left != 0 {
            let offset = page % 64;
            let len = left.min(64 - offset);
            let mask = (u64::MAX >> (64 - len)) << offset;
            if dirty {
                self.dirty[page / 64] |= mask;
            } else {
                self.dirty[page / 64] &= !mask;
            }
            page += len;
            left -= len;
        }
    }
}
impl HostMap {
    /// Every kernel reset records both guest dirty bits and independent CPU
    /// epochs. Guest `written_pages` reset cannot erase a CpuWriteStamp update.
    pub(super) fn harvest(&mut self, index: usize, addr: u64, len: u64) -> Result<(), Fail> {
        self.harvest_counted(index, addr, len, None)
    }

    fn harvest_counted(
        &mut self,
        index: usize,
        addr: u64,
        len: u64,
        watch: Option<&mut WatchCapture>,
    ) -> Result<(), Fail> {
        if self.maps[index].watch_failed {
            return Err(Fail { addr, size: len });
        }
        if !self.maps[index].native {
            return Ok(());
        }
        let watcher = self
            .native_watch
            .as_ref()
            .expect("registered native write watch");
        let mapping = &mut self.maps[index];
        let trace_mapping = watch
            .as_ref()
            .filter(|watch| watch.geometry.is_some())
            .map(|_| {
                (
                    Arc::as_ptr(&mapping.identity) as usize,
                    mapping.addr,
                    mapping.shared.is_some(),
                )
            });
        let result = watcher
            .harvest(addr, len, watch, trace_mapping, |region| {
                let first = ((region.start - mapping.addr) / PAGE_SIZE) as usize;
                let count = ((region.end - region.start) / PAGE_SIZE) as usize;
                mapping.cpu_written_range(first, count);
                mapping.set_dirty(first, count, true);
            })
            .map_err(|error| {
                // Never turn a live kernel I/O failure into an assumed-clean stamp.
                // An ioctl may have reset pages before failing. Poison this
                // reservation permanently rather than permit a clean retry.
                mapping.watch_failed = true;
                eprintln!("memory: native write watch scan {addr:#x}+{len:#x} failed: {error}");
                Fail { addr, size: len }
            });
        if result.is_err() {
            let (start, end) = (mapping.addr, mapping.addr + mapping.len);
            self.invalidate_source_receipts(start, end);
        }
        result
    }

    pub fn cpu_write_stamp(&mut self, addr: u64, len: u64) -> Result<Option<CpuWriteStamp>, Fail> {
        self.cpu_write_stamp_observed(addr, len, &mut CpuWriteObservation::default())
    }

    pub fn cpu_write_stamp_observed(
        &mut self,
        addr: u64,
        len: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<Option<CpuWriteStamp>, Fail> {
        Ok(self
            .observed_span(addr, len, observation)?
            .map(|span| span.stamp(span.mapping.cpu_epochs.checkpoint())))
    }

    fn observed_span(
        &mut self,
        addr: u64,
        len: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<Option<ObservedSpan<'_>>, Fail> {
        if len == 0 {
            return Ok(None);
        }
        let Some(end) = addr
            .checked_add(len)
            .and_then(|v| v.checked_add(PAGE_SIZE - 1))
        else {
            return Ok(None);
        };
        let start = addr & !(PAGE_SIZE - 1);
        let page_end = end & !(PAGE_SIZE - 1);
        let size = page_end - start;
        if let Some(hit) = observation.last_hit
            && start >= hit.covered_lo
            && page_end <= hit.covered_hi
            && self.maps.get(hit.map_index).is_some_and(|mapping| {
                Arc::as_ptr(&mapping.identity) as usize == hit.identity_ptr
                    && mapping.observation_topology == hit.topology
                    && !mapping.watch_failed
            })
        {
            self.mark_watched_pages(hit.map_index, start, page_end);
            return Ok(Some(ObservedSpan {
                mapping: &self.maps[hit.map_index],
                addr: start,
                len: size,
            }));
        }
        let Ok((index, first, count)) = self.find_span(start, size) else {
            return Ok(None);
        };
        if !self.maps[index].native || !self.maps[index].state.allow(first, count, false) {
            return Ok(None);
        }
        self.observe_cpu_range(index, start, size, observation)?;
        self.mark_watched_pages(index, start, page_end);
        Ok(Some(ObservedSpan {
            mapping: &self.maps[index],
            addr: start,
            len: size,
        }))
    }

    pub fn cpu_write_unchanged(&mut self, stamp: &CpuWriteStamp) -> Result<bool, Fail> {
        self.cpu_write_unchanged_observed(stamp, &mut CpuWriteObservation::default())
    }

    pub fn cpu_write_unchanged_observed(
        &mut self,
        stamp: &CpuWriteStamp,
        observation: &mut CpuWriteObservation,
    ) -> Result<bool, Fail> {
        let Ok((index, first, count)) = self.find_span(stamp.addr, stamp.len) else {
            return Ok(false);
        };
        if !self.maps[index].native
            || !Arc::ptr_eq(&self.maps[index].identity, &stamp.identity)
            || !self.maps[index].state.allow(first, count, false)
        {
            return Ok(false);
        }
        self.observe_cpu_range(index, stamp.addr, stamp.len, observation)?;
        Ok(self.maps[index]
            .cpu_epochs
            .unchanged_since(first, count, stamp.clock))
    }

    fn observe_cpu_range(
        &mut self,
        index: usize,
        addr: u64,
        len: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<(), Fail> {
        let mapping = &self.maps[index];
        // A different consumer can poison the backend after this token scanned
        // its pages. Cached coverage must not hide that failure.
        if mapping.watch_failed {
            return Err(Fail { addr, size: len });
        }
        let identity_ptr = Arc::as_ptr(&mapping.identity) as usize;
        let topology = mapping.observation_topology;
        let position = observation
            .mappings
            .iter()
            .position(|entry| Arc::ptr_eq(&entry.identity, &mapping.identity));
        let position = position.unwrap_or_else(|| {
            observation.mappings.push(ObservedMapping {
                identity: mapping.identity.clone(),
                topology,
                covered: Vec::new(),
            });
            observation.mappings.len() - 1
        });
        let entry = &mut observation.mappings[position];
        if entry.topology != topology {
            entry.covered.clear();
            entry.topology = topology;
        }
        let end = addr.checked_add(len).ok_or(Fail { addr, size: len })?;
        let first = entry.covered.partition_point(|&(_, hi)| hi < addr);
        // This period/topology already scanned the whole interval. Coverage
        // skips only redundant harvest planning and its unchanged merge;
        // callers still check their original stamps against current epochs.
        if let Some(&(lo, hi)) = entry
            .covered
            .get(first)
            .filter(|&&(lo, hi)| lo <= addr && end <= hi)
        {
            observation.last_hit = Some(LastHit {
                map_index: index,
                identity_ptr,
                topology,
                covered_lo: lo,
                covered_hi: hi,
            });
            return Ok(());
        }
        let mut at = addr;
        // Scan only requested gaps, never a whole heap or alias reservation.
        // Tracked host writes still advance the page epochs checked below.
        for &(lo, hi) in &entry.covered[first..] {
            if hi <= at {
                continue;
            }
            if lo >= end {
                break;
            }
            if lo > at {
                self.harvest_counted(
                    index,
                    at,
                    lo - at,
                    observation.watch_active.then_some(&mut observation.watch),
                )?;
            }
            at = hi.min(end);
            if at == end {
                break;
            }
        }
        if at < end {
            self.harvest_counted(
                index,
                at,
                end - at,
                observation.watch_active.then_some(&mut observation.watch),
            )?;
        }
        let mut last = first;
        let (mut lo, mut hi) = (addr, end);
        while let Some(&(start, stop)) = entry.covered.get(last) {
            if start > hi {
                break;
            }
            lo = lo.min(start);
            hi = hi.max(stop);
            last += 1;
        }
        entry.covered.splice(first..last, [(lo, hi)]);
        observation.last_hit = Some(LastHit {
            map_index: index,
            identity_ptr,
            topology,
            covered_lo: lo,
            covered_hi: hi,
        });
        Ok(())
    }

    pub(crate) fn mark_cpu_dirty(&mut self, addr: u64, len: u64) {
        self.record_write_epochs(addr, len, false);
    }

    pub(super) fn mark_canonical_dirty(&mut self, addr: u64, len: u64) {
        self.record_write_epochs(addr, len, true);
    }

    /// One publication owns its page accounting and exact byte-version cut.
    /// The caller validated one canonical backing and preserved every page.
    pub(super) fn mark_canonical_ranges(
        &mut self,
        addr: u64,
        ranges: &[std::ops::Range<usize>],
        pages: &[(u64, u64)],
    ) {
        if ranges.is_empty() {
            return;
        }
        for &(lo, hi) in pages {
            self.record_write_pages(lo, hi, true);
        }
        let (index, _) = self.locate(addr).expect("validated canonical backing");
        let mapping = &mut self.maps[index];
        if mapping.native {
            let base = mapping.addr;
            mapping.canonical_epochs.write_many(
                base,
                ranges
                    .iter()
                    .map(|range| (addr + range.start as u64, addr + range.end as u64)),
            );
        }
    }

    fn record_write_epochs(&mut self, addr: u64, len: u64, canonical: bool) {
        let Some(end) = addr.checked_add(len).filter(|_| len != 0) else {
            return;
        };
        self.record_write_pages(addr, end, canonical);
        if canonical {
            let selected = self.overlapping_maps(addr, end);
            for mapping in &mut self.maps[selected] {
                let lo = addr.max(mapping.addr);
                let hi = end.min(mapping.addr + mapping.len);
                if mapping.native && lo < hi {
                    let base = mapping.addr;
                    mapping.canonical_epochs.write(base, lo, hi);
                }
            }
        }
    }

    fn record_write_pages(&mut self, addr: u64, end: u64, canonical: bool) {
        let selected = self.overlapping_maps(addr, end);
        let reason = if canonical {
            "canonical-write-admission"
        } else {
            "tracked-cpu-write-admission"
        };
        self.invalidate_source_receipts_in(selected.clone(), addr, end, reason);
        let has_receipts = self.has_cpu_source_receipts;
        for mapping in &mut self.maps[selected] {
            if !canonical && !mapping.has_watched_pages && !has_receipts {
                continue;
            }
            let lo = addr.max(mapping.addr);
            let hi = end.min(mapping.addr + mapping.len);
            if lo >= hi {
                continue;
            }
            let first = ((lo - mapping.addr) / PAGE_SIZE) as usize;
            let last = (hi - mapping.addr).div_ceil(PAGE_SIZE) as usize;
            let count = last - first;
            mapping.set_dirty(first, count, true);
            if canonical {
                mapping.cpu_epochs.written_range(first, count);
            } else {
                mapping.cpu_written_range(first, count);
            }
        }
    }
}
