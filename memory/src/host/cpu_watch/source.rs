//! GPU source validity separates exact canonical stores from native page writes.
use super::*;
use crate::{Error, GuestAddr};
use std::ops::{Bound, Range};
use std::{
    collections::BTreeMap,
    mem::MaybeUninit,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

mod first_write;
pub use first_write::CpuSourceLease;

/// Not CPU ownership: pair with the consumer's original GPU-content lineage.
/// Canonical stores invalidate exactly their bytes; native/host stores and ABA
/// invalidate their whole page. Capture only at a checked producer handoff.
pub struct CpuSourceStamp {
    native: CpuWriteStamp,
    addr: u64,
    len: u64,
    canonical: u64,
    // Monotonic high-water marks proven unchanged across this exact whole
    // stamp range. Never grants future freshness; lets later checks skip
    // untouched PageEpochs groups and identical checkpoints in O(1).
    verified_native: AtomicU64,
    verified_canonical: AtomicU64,
    first_write: Option<Arc<AtomicBool>>,
}

impl Clone for CpuSourceStamp {
    fn clone(&self) -> Self {
        Self {
            native: self.native.clone(),
            addr: self.addr,
            len: self.len,
            canonical: self.canonical,
            verified_native: AtomicU64::new(self.verified_native.load(Ordering::Relaxed)),
            verified_canonical: AtomicU64::new(self.verified_canonical.load(Ordering::Relaxed)),
            first_write: self.first_write.clone(),
        }
    }
}

impl CpuSourceStamp {
    pub fn watch_lease(&self) -> Option<CpuSourceLease> {
        self.first_write.clone().map(CpuSourceLease::from_witness)
    }

    pub fn range(&self) -> (crate::GuestAddr, u64) {
        (crate::GuestAddr::new(self.addr), self.len)
    }

    pub fn verified_clocks(&self) -> (u64, u64) {
        (
            self.verified_native.load(Ordering::Relaxed),
            self.verified_canonical.load(Ordering::Relaxed),
        )
    }

    fn status(
        &self,
        mapping: &Mapping,
        range: Range<u64>,
        first: usize,
        count: usize,
    ) -> CpuSourceStatus {
        let native_clock = self.verified_native.load(Ordering::Relaxed);
        let canonical_clock = self.verified_canonical.load(Ordering::Relaxed);
        let native = mapping
            .source_epochs
            .unchanged_since(first, count, native_clock);
        let canonical = mapping
            .canonical_epochs
            .pages_unchanged_since(first, count, canonical_clock)
            || mapping
                .canonical_epochs
                .newer(range.clone(), canonical_clock)
                .next()
                .is_none();
        if native && canonical && range.start == self.addr && range.end == self.addr + self.len {
            self.verified_native
                .fetch_max(mapping.source_epochs.checkpoint(), Ordering::Relaxed);
            self.verified_canonical
                .fetch_max(mapping.canonical_epochs.clock, Ordering::Relaxed);
        }
        match (native, canonical) {
            (true, true) => CpuSourceStatus::Unchanged,
            (false, true) => CpuSourceStatus::NativeWrite,
            (true, false) => CpuSourceStatus::CanonicalWrite,
            (false, false) => CpuSourceStatus::NativeAndCanonicalWrite,
        }
    }
}

/// `NativeWrite` identifies a native/host page-proof mismatch, including
/// conservative revocation/topology invalidation, not an exact store address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CpuSourceStatus {
    Unchanged,
    OutsideCapture,
    MappingChanged,
    NativeWrite,
    CanonicalWrite,
    NativeAndCanonicalWrite,
}

/// Exact changed bytes to capture at this observation cut. No result grants
/// permission to skip a later observation or claims GPU byte authority.
pub enum CpuSourceChanges {
    Unchanged,
    Whole(CpuSourceStamp),
    Partial {
        stamp: CpuSourceStamp,
        ranges: Vec<Range<u64>>,
    },
}

/// A read loan through the original checked mapping, not a borrow of live RAM.
/// It admits copies of exact subranges only while the address space is loaned.
#[derive(Clone, Copy)]
pub struct CpuSourceBytes<'a> {
    mapping: &'a Mapping,
    start: u64,
    end: u64,
}

impl CpuSourceBytes<'_> {
    /// Original reservation/backing, without another lookup or file lease.
    /// The process-local identity is valid while that reservation is live.
    pub fn diagnostic_mapping(self, address: u64) -> (usize, u64, u64, bool) {
        let mapping = self.mapping;
        (
            Arc::as_ptr(&mapping.identity) as usize,
            address - mapping.addr,
            mapping.observation_topology,
            mapping.shared.is_some(),
        )
    }
    /// Compare the exact subrange against its original witness without
    /// re-observing the enclosing mapping or widening canonical writes.
    pub fn changes(self, range: Range<u64>, original: Option<&CpuSourceStamp>) -> CpuSourceChanges {
        self.changes_with_clocks(range, original, None)
    }

    pub fn changes_with_clocks(
        self,
        range: Range<u64>,
        original: Option<&CpuSourceStamp>,
        verified: Option<(&AtomicU64, &AtomicU64, bool)>,
    ) -> CpuSourceChanges {
        assert!(self.start <= range.start && range.start < range.end && range.end <= self.end);
        let stamp = || self.stamp(&range, None);
        let Some(original) = original.filter(|original| {
            range.start >= original.addr
                && range.end <= original.addr + original.len
                && Arc::ptr_eq(&self.mapping.identity, &original.native.identity)
        }) else {
            return CpuSourceChanges::Whole(stamp());
        };
        let ranges = changed_ranges(self.mapping, original, range.clone(), verified);
        match ranges.as_slice() {
            [] => CpuSourceChanges::Unchanged,
            [only] if *only == range => CpuSourceChanges::Whole(stamp()),
            _ => CpuSourceChanges::Partial {
                stamp: stamp(),
                ranges,
            },
        }
    }

    fn stamp(self, range: &Range<u64>, first_write: Option<Arc<AtomicBool>>) -> CpuSourceStamp {
        let addr = range.start & !(PAGE_SIZE - 1);
        let end = range.end.next_multiple_of(PAGE_SIZE);
        let native_clock = self.mapping.source_epochs.checkpoint();
        let canonical_clock = self.mapping.canonical_epochs.clock;
        let native = ObservedSpan {
            mapping: self.mapping,
            addr,
            len: end - addr,
        }
        .stamp(native_clock);
        CpuSourceStamp {
            native,
            addr: range.start,
            len: range.end - range.start,
            canonical: canonical_clock,
            verified_native: AtomicU64::new(native_clock),
            verified_canonical: AtomicU64::new(canonical_clock),
            first_write,
        }
    }

    fn pointer(self, address: u64, size: u64) -> Option<u64> {
        if address < self.start || address.checked_add(size)? > self.end {
            return None;
        }
        Some(
            self.mapping
                .shared
                .as_ref()
                .map_or(address, |view| view.address(address - self.mapping.addr)),
        )
    }

    pub fn append(self, at: GuestAddr, size: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        let addr = at.get();
        if self
            .pointer(addr, size as u64)
            .is_some_and(|pointer| HostMap::read_append_direct(pointer, size, out))
        {
            Ok(())
        } else {
            Err(Error::Unreadable {
                addr,
                size: size as u64,
            })
        }
    }

    pub fn capture<'out>(
        self,
        at: GuestAddr,
        out: &'out mut [MaybeUninit<u8>],
    ) -> Result<&'out [u8], Error> {
        let (addr, size) = (at.get(), out.len() as u64);
        self.pointer(addr, size)
            .map(|pointer| HostMap::read_uninit_direct(pointer, out))
            .ok_or(Error::Unreadable { addr, size })
    }
}

/// Current interval versions, keyed by exclusive end so a clipped overlap
/// starts with one seek, including the interval straddling its start.
#[derive(Default)]
pub(in crate::host) struct CanonicalEpochs {
    clock: u64,
    ranges: BTreeMap<u64, (u64, u64)>,
    page_epochs: PageEpochs,
}

impl CanonicalEpochs {
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    #[inline]
    pub(super) fn pages_unchanged_since(&self, first: usize, count: usize, since: u64) -> bool {
        self.page_epochs.unchanged_since(first, count, since)
    }

    pub(super) fn write(&mut self, base: u64, start: u64, end: u64) {
        self.write_many(base, [(start, end)]);
    }

    /// All ranges belong to one AddressSpace-owned publication. No consumer
    /// can capture a source watermark between its individual masked stores.
    pub(super) fn write_many(&mut self, base: u64, ranges: impl IntoIterator<Item = (u64, u64)>) {
        let mut ranges = ranges.into_iter();
        let Some(first) = ranges.next() else { return };
        self.clock = self
            .clock
            .checked_add(1)
            .expect("canonical epoch exhausted");
        let clock = self.clock;
        self.page_epochs.set_clock(clock);
        for (start, end) in std::iter::once(first).chain(ranges) {
            if start >= end {
                continue;
            }
            self.write_version(start, end);
            let first_page = ((start - base) / PAGE_SIZE) as usize;
            let end_page = (end - base).div_ceil(PAGE_SIZE) as usize;
            self.page_epochs
                .mark_range_at(first_page, end_page - first_page, clock);
        }
    }

    fn write_version(&mut self, start: u64, end: u64) {
        let old: Vec<_> = self.overlaps(start..end).collect();
        for (range, version) in old {
            let (lo, hi) = (range.start, range.end);
            self.ranges.remove(&hi);
            if lo < start {
                self.ranges.insert(start, (lo, version));
            }
            if hi > end {
                self.ranges.insert(hi, (end, version));
            }
        }
        self.ranges.insert(end, (start, self.clock));
    }

    fn overlaps(&self, range: Range<u64>) -> impl Iterator<Item = (Range<u64>, u64)> + '_ {
        self.ranges
            .range((Bound::Excluded(range.start), Bound::Unbounded))
            .take_while(move |(_, (start, _))| *start < range.end)
            .map(|(&end, &(start, epoch))| (start..end, epoch))
    }

    fn newer(&self, range: Range<u64>, epoch: u64) -> impl Iterator<Item = Range<u64>> + '_ {
        let rows = (self.clock > epoch).then(|| self.overlaps(range.clone()));
        rows.into_iter().flatten().filter_map(move |(old, last)| {
            (last > epoch).then(|| range.start.max(old.start)..range.end.min(old.end))
        })
    }
}

impl HostMap {
    pub fn cpu_source_observe(
        &mut self,
        range: Range<u64>,
        observation: &mut CpuWriteObservation,
    ) -> Result<Option<CpuSourceBytes<'_>>, Fail> {
        Ok(self
            .observed_span(range.start, range.end - range.start, observation)?
            .map(|span| CpuSourceBytes {
                mapping: span.mapping,
                start: range.start,
                end: range.end,
            }))
    }

    pub fn cpu_source_stamp(
        &mut self,
        addr: u64,
        len: u64,
    ) -> Result<Option<CpuSourceStamp>, Fail> {
        self.cpu_source_stamp_observed(addr, len, &mut CpuWriteObservation::default())
    }

    pub fn cpu_source_stamp_observed(
        &mut self,
        addr: u64,
        len: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<Option<CpuSourceStamp>, Fail> {
        let Some(span) = self.observed_span(addr, len, observation)? else {
            return Ok(None);
        };
        let native_clock = span.mapping.source_epochs.checkpoint();
        let canonical_clock = span.mapping.canonical_epochs.clock;
        Ok(Some(CpuSourceStamp {
            native: span.stamp(native_clock),
            addr,
            len,
            canonical: canonical_clock,
            verified_native: AtomicU64::new(native_clock),
            verified_canonical: AtomicU64::new(canonical_clock),
            first_write: None,
        }))
    }

    pub fn cpu_source_unchanged(&mut self, stamp: &CpuSourceStamp) -> Result<bool, Fail> {
        self.cpu_source_unchanged_observed(stamp, &mut CpuWriteObservation::default())
    }

    pub fn cpu_source_unchanged_observed(
        &mut self,
        stamp: &CpuSourceStamp,
        observation: &mut CpuWriteObservation,
    ) -> Result<bool, Fail> {
        self.cpu_source_unchanged_range_observed(stamp, stamp.addr, stamp.len, observation)
    }

    pub fn cpu_source_unchanged_range_observed(
        &mut self,
        stamp: &CpuSourceStamp,
        addr: u64,
        len: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<bool, Fail> {
        Ok(
            self.cpu_source_status_observed(stamp, addr, len, observation)?
                == CpuSourceStatus::Unchanged,
        )
    }

    pub fn cpu_source_status_observed(
        &mut self,
        stamp: &CpuSourceStamp,
        addr: u64,
        len: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<CpuSourceStatus, Fail> {
        let Some(end) = addr
            .checked_add(len)
            .filter(|&end| len != 0 && addr >= stamp.addr && end <= stamp.addr + stamp.len)
        else {
            return Ok(CpuSourceStatus::OutsideCapture);
        };
        let lo = addr & !(PAGE_SIZE - 1);
        let hi = end
            .checked_add(PAGE_SIZE - 1)
            .ok_or(Fail { addr, size: len })?
            & !(PAGE_SIZE - 1);
        let Ok((index, first, count)) = self.find_span(lo, hi - lo) else {
            return Ok(CpuSourceStatus::MappingChanged);
        };
        let mapping = &self.maps[index];
        if !mapping.native
            || !Arc::ptr_eq(&mapping.identity, &stamp.native.identity)
            || !mapping.state.allow(first, count, false)
        {
            return Ok(CpuSourceStatus::MappingChanged);
        }
        self.observe_cpu_range(index, lo, hi - lo, observation)?;
        Ok(stamp.status(&self.maps[index], addr..end, first, count))
    }
}

fn changed_ranges(
    mapping: &Mapping,
    original: &CpuSourceStamp,
    range: Range<u64>,
    verified: Option<(&AtomicU64, &AtomicU64, bool)>,
) -> Vec<Range<u64>> {
    let checkpoint = mapping.source_epochs.checkpoint();
    let canonical_now = mapping.canonical_epochs.clock;
    let mut native_clock = original.verified_native.load(Ordering::Relaxed);
    let mut canonical_clock = original.verified_canonical.load(Ordering::Relaxed);
    if let Some((v_native, v_canon, _)) = verified {
        native_clock = native_clock.max(v_native.load(Ordering::Relaxed));
        canonical_clock = canonical_clock.max(v_canon.load(Ordering::Relaxed));
    }
    if native_clock == checkpoint && canonical_clock == canonical_now {
        return Vec::new();
    }
    let first = ((range.start - mapping.addr) / PAGE_SIZE) as usize;
    let last = ((range.end - 1 - mapping.addr) / PAGE_SIZE) as usize;
    let mut ranges: Vec<Range<u64>> = Vec::new();
    let append = |ranges: &mut Vec<Range<u64>>, next: Range<u64>| {
        if let Some(tail) = ranges.last_mut().filter(|tail| next.start <= tail.end) {
            tail.end = tail.end.max(next.end);
        } else {
            ranges.push(next);
        }
    };
    let canonical_unchanged = canonical_clock == canonical_now
        || mapping.canonical_epochs.is_empty()
        || mapping
            .canonical_epochs
            .pages_unchanged_since(first, last - first + 1, canonical_clock);
    if canonical_unchanged {
        if native_clock != checkpoint {
            mapping
                .source_epochs
                .for_each_newer_page(first..last + 1, native_clock, |page| {
                    let start = mapping.addr + page as u64 * PAGE_SIZE;
                    append(
                        &mut ranges,
                        range.start.max(start)..range.end.min(start + PAGE_SIZE),
                    );
                });
        }
    } else if native_clock == checkpoint {
        for dirty in mapping.canonical_epochs.newer(range.clone(), canonical_clock) {
            append(
                &mut ranges,
                range.start.max(dirty.start & !(PAGE_SIZE - 1))
                    ..range.end.min(dirty.end.next_multiple_of(PAGE_SIZE)),
            );
        }
    } else {
        // A canonical write still recaptures the touched page clip, but only
        // after exact byte overlap with this source witness, not its page envelope.
        let mut canonical = mapping
            .canonical_epochs
            .newer(range.clone(), canonical_clock)
            .map(|dirty| {
                range.start.max(dirty.start & !(PAGE_SIZE - 1))
                    ..range.end.min(dirty.end.next_multiple_of(PAGE_SIZE))
            })
            .peekable();
        mapping
            .source_epochs
            .for_each_newer_page(first..last + 1, native_clock, |page| {
                let start = mapping.addr + page as u64 * PAGE_SIZE;
                let clipped = range.start.max(start)..range.end.min(start + PAGE_SIZE);
                while let Some(dirty) = canonical.next_if(|dirty| dirty.start <= clipped.start) {
                    append(&mut ranges, dirty);
                }
                append(&mut ranges, clipped);
            });
        for dirty in canonical {
            append(&mut ranges, dirty);
        }
    }
    if ranges.is_empty() {
        if let Some((v_native, v_canon, true)) = verified {
            v_native.fetch_max(checkpoint, Ordering::Relaxed);
            v_canon.fetch_max(canonical_now, Ordering::Relaxed);
        }
        if range.start == original.addr && range.end == original.addr + original.len {
            original
                .verified_native
                .fetch_max(checkpoint, Ordering::Relaxed);
            original
                .verified_canonical
                .fetch_max(canonical_now, Ordering::Relaxed);
        }
    }
    ranges
}
