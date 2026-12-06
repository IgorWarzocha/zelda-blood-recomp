//! Original CPU/GPU ownership, shared independently from the renderer.
//! Readers take SharedSpace before this owner. A pending write transaction
//! bridges native guard arming and publication of the actual GPU receipt.
use super::*;
use std::ops::ControlFlow;
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, Default)]
pub(in crate::graphics::guest_memory) struct Authority(Arc<Mutex<State>>);

struct DirectWritePool {
    pool: Arc<Pool>,
    min_start: u64,
    max_end: u64,
    ranges: Vec<Range<u64>>,
}

struct DirectWriteBatch {
    receipt: WriteReceipt,
    min_start: u64,
    max_end: u64,
    buckets: [u64; 4],
    pools: Vec<DirectWritePool>,
}

pub(super) struct DirectWriteLog {
    batches: Vec<DirectWriteBatch>,
    live_min: u64,
    live_max: u64,
    live_buckets: [u64; 4],
}

impl Default for DirectWriteLog {
    fn default() -> Self {
        Self {
            batches: Vec::new(),
            live_min: u64::MAX,
            live_max: 0,
            live_buckets: [0; 4],
        }
    }
}

#[inline]
fn range_buckets(start: u64, end: u64) -> [u64; 4] {
    if start >= end {
        return [0; 4];
    }
    let first = start >> 24;
    let last = (end - 1) >> 24;
    if last.saturating_sub(first) >= 256 {
        return [!0u64; 4];
    }
    let mut bits = [0u64; 4];
    let mut b = first;
    while b <= last {
        let idx = (b & 255) as usize;
        bits[idx >> 6] |= 1u64 << (idx & 63);
        b += 1;
    }
    bits
}

#[inline]
fn buckets_or(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    [a[0] | b[0], a[1] | b[1], a[2] | b[2], a[3] | b[3]]
}

#[inline]
fn buckets_intersect(a: [u64; 4], b: [u64; 4]) -> bool {
    ((a[0] & b[0]) | (a[1] & b[1]) | (a[2] & b[2]) | (a[3] & b[3])) != 0
}

#[inline]
fn overlaps_sorted(ranges: &[Range<u64>], query: &Range<u64>) -> bool {
    let idx = ranges.partition_point(|r| r.end <= query.start);
    idx < ranges.len() && ranges[idx].start < query.end
}

fn subtract_range(ranges: &mut Vec<Range<u64>>, cut: &Range<u64>) {
    if cut.is_empty() || ranges.is_empty() {
        return;
    }
    let first = ranges.partition_point(|r| r.end <= cut.start);
    if first == ranges.len() || ranges[first].start >= cut.end {
        return;
    }
    let mut out = Vec::with_capacity(ranges.len() + 1);
    out.extend_from_slice(&ranges[..first]);
    let mut i = first;
    while i < ranges.len() && ranges[i].start < cut.end {
        let r = &ranges[i];
        if r.start < cut.start {
            out.push(r.start..cut.start);
        }
        if r.end > cut.end {
            out.push(cut.end..r.end);
        }
        i += 1;
    }
    out.extend_from_slice(&ranges[i..]);
    *ranges = out;
}

impl DirectWriteLog {
    #[inline]
    pub(super) fn any(&self) -> bool {
        !self.batches.is_empty()
    }

    fn refresh_bounds(&mut self) {
        let mut live_min = u64::MAX;
        let mut live_max = 0u64;
        let mut live_buckets = [0u64; 4];
        for b in &self.batches {
            live_min = live_min.min(b.min_start);
            live_max = live_max.max(b.max_end);
            live_buckets = buckets_or(live_buckets, b.buckets);
        }
        self.live_min = live_min;
        self.live_max = live_max;
        self.live_buckets = live_buckets;
    }

    pub(super) fn prune_for_push(&mut self) {
        let before = self.batches.len();
        let poll_gpu = before >= 8;
        let mut incomplete: smallvec::SmallVec<[nvn::Submission; 4]> = smallvec::SmallVec::new();
        self.batches.retain(|b| {
            if b.receipt.0.is_known_complete() {
                return false;
            }
            if !poll_gpu {
                return true;
            }
            if incomplete.iter().any(|t| t.same_timeline(&b.receipt.0)) {
                return true;
            }
            if b.receipt.0.completed().unwrap_or(false) {
                false
            } else {
                incomplete.push(b.receipt.0.clone());
                true
            }
        });
        if self.batches.len() != before {
            self.refresh_bounds();
        }
    }

    pub(super) fn prune_known_complete(&mut self) {
        let before = self.batches.len();
        let mut incomplete: smallvec::SmallVec<[nvn::Submission; 4]> = smallvec::SmallVec::new();
        self.batches.retain(|b| {
            if b.receipt.0.is_known_complete() {
                return false;
            }
            if incomplete.iter().any(|t| t.same_timeline(&b.receipt.0)) {
                return true;
            }
            if b.receipt.0.completed().unwrap_or(false) {
                false
            } else {
                incomplete.push(b.receipt.0.clone());
                true
            }
        });
        if self.batches.len() != before {
            self.refresh_bounds();
        }
    }

    pub(super) fn push_batch(
        &mut self,
        receipt: &nvn::Submission,
        mut direct_writes: Vec<CpuSpan>,
    ) {
        self.prune_for_push();
        if direct_writes.is_empty() {
            return;
        }
        direct_writes.sort_unstable_by_key(|w| (w.pool.serial, w.range.start));
        let mut pools = Vec::new();
        let mut batch_min = u64::MAX;
        let mut batch_max = 0u64;
        let mut batch_buckets = [0u64; 4];
        let mut i = 0;
        while i < direct_writes.len() {
            let serial = direct_writes[i].pool.serial;
            let pool = direct_writes[i].pool.clone();
            let mut ranges: Vec<Range<u64>> = Vec::new();
            while i < direct_writes.len() && direct_writes[i].pool.serial == serial {
                let r = direct_writes[i].range.clone();
                if !r.is_empty() {
                    if let Some(last) = ranges.last_mut()
                        && r.start <= last.end
                    {
                        last.end = last.end.max(r.end);
                    } else {
                        ranges.push(r);
                    }
                }
                i += 1;
            }
            if let (Some(first), Some(last)) = (ranges.first(), ranges.last()) {
                let min_start = first.start;
                let max_end = last.end;
                batch_min = batch_min.min(min_start);
                batch_max = batch_max.max(max_end);
                for r in &ranges {
                    batch_buckets = buckets_or(batch_buckets, range_buckets(r.start, r.end));
                }
                pools.push(DirectWritePool {
                    pool,
                    min_start,
                    max_end,
                    ranges,
                });
            }
        }
        if !pools.is_empty() {
            self.live_min = self.live_min.min(batch_min);
            self.live_max = self.live_max.max(batch_max);
            self.live_buckets = buckets_or(self.live_buckets, batch_buckets);
            self.batches.push(DirectWriteBatch {
                receipt: WriteReceipt(receipt.clone()),
                min_start: batch_min,
                max_end: batch_max,
                buckets: batch_buckets,
                pools,
            });
        }
    }

    pub(super) fn remove(&mut self, cut: Range<u64>) {
        if cut.is_empty()
            || self.batches.is_empty()
            || cut.end <= self.live_min
            || cut.start >= self.live_max
        {
            return;
        }
        let mut changed = false;
        self.batches.retain_mut(|batch| {
            if batch.receipt.0.is_known_complete() {
                changed = true;
                return false;
            }
            if cut.end <= batch.min_start || cut.start >= batch.max_end {
                return true;
            }
            let mut batch_min = u64::MAX;
            let mut batch_max = 0u64;
            let mut batch_buckets = [0u64; 4];
            batch.pools.retain_mut(|entry| {
                if cut.end > entry.min_start && cut.start < entry.max_end {
                    subtract_range(&mut entry.ranges, &cut);
                    changed = true;
                    if let (Some(first), Some(last)) = (entry.ranges.first(), entry.ranges.last()) {
                        entry.min_start = first.start;
                        entry.max_end = last.end;
                    } else {
                        return false;
                    }
                }
                batch_min = batch_min.min(entry.min_start);
                batch_max = batch_max.max(entry.max_end);
                for r in &entry.ranges {
                    batch_buckets = buckets_or(batch_buckets, range_buckets(r.start, r.end));
                }
                true
            });
            if batch.pools.is_empty() {
                changed = true;
                false
            } else {
                batch.min_start = batch_min;
                batch.max_end = batch_max;
                batch.buckets = batch_buckets;
                true
            }
        });
        if changed {
            self.refresh_bounds();
        }
    }

    fn overlapping_pools(
        &self,
        range: Range<u64>,
    ) -> impl Iterator<Item = (&WriteReceipt, &DirectWritePool)> + '_ {
        let query_buckets = range_buckets(range.start, range.end);
        let any_hit = !self.batches.is_empty()
            && range.end > self.live_min
            && range.start < self.live_max
            && buckets_intersect(self.live_buckets, query_buckets);
        let batches = if any_hit {
            self.batches.as_slice()
        } else {
            &[]
        };
        batches.iter().rev().flat_map(move |batch| {
            let live = !batch.receipt.0.is_known_complete()
                && range.end > batch.min_start
                && range.start < batch.max_end
                && buckets_intersect(batch.buckets, query_buckets);
            let pools = if live { batch.pools.as_slice() } else { &[] };
            let query = range.clone();
            pools.iter().filter_map(move |entry| {
                (query.end > entry.min_start
                    && query.start < entry.max_end
                    && overlaps_sorted(&entry.ranges, &query))
                .then_some((&batch.receipt, entry))
            })
        })
    }

    pub(super) fn overlaps(
        &self,
        range: Range<u64>,
    ) -> impl Iterator<Item = (&WriteReceipt, &Arc<Pool>)> + '_ {
        self.overlapping_pools(range)
            .map(|(receipt, entry)| (receipt, &entry.pool))
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) guards: residency::Intervals<u64>,
    pub(super) versions: residency::Intervals<WriteReceipt>,
    pub(super) raw: residency::Intervals<Backing>,
    pub(super) direct_writes: DirectWriteLog,
    pub(super) images: BTreeMap<u64, Vec<ImagePage>>,
    pending: Option<PendingWrites>,
    // A Ready gate may pin canonical holes before its input snapshot. The
    // actual writer and page generations are still unpublished.
    pub(super) preserving: residency::Intervals<()>,
}

/// The original admitted raw owners also exclude CPU reads until submission.
/// Converted images contribute only their selected CPU byte footprint.
#[derive(Default)]
pub(super) struct PendingWrites {
    pub(super) raw: residency::Intervals<Backing>,
    pub(super) converted: residency::Intervals<()>,
}

impl PendingWrites {
    pub(super) fn hole_cursor(&self) -> PendingHoles<'_> {
        PendingHoles {
            raw: self.raw.hole_cursor(),
            converted: self.converted.hole_cursor(),
        }
    }

    pub(super) fn overlaps(&self, range: Range<u64>) -> bool {
        self.raw.any_overlap(range.clone()) || self.converted.any_overlap(range)
    }
}

pub(super) struct PendingHoles<'a> {
    raw: residency::HoleCursor<'a, Backing>,
    converted: residency::HoleCursor<'a, ()>,
}

impl PendingHoles<'_> {
    pub(super) fn try_visit<B>(
        &mut self,
        range: &Range<u64>,
        mut visit: impl FnMut(Range<u64>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        self.raw
            .try_visit(range, |hole| self.converted.try_visit(&hole, &mut visit))
    }
}

impl Authority {
    pub(super) fn lock(&self) -> Result<MutexGuard<'_, State>, BootFault> {
        super::super::read_owner::lock(&self.0, "cpu_authority")
    }

    pub(in crate::graphics::guest_memory) fn canonical_operand(
        &self,
        address: u64,
        size: u64,
    ) -> bool {
        let Some(end) = address.checked_add(size) else {
            return false;
        };
        self.lock()
            .is_ok_and(|state| state.canonical_operand(address, end - address))
    }

    /// Move the exact exclusion already used by ordered input capture.
    /// Caller holds SharedSpace before any native guard can become observable.
    pub(super) fn begin_arming(
        &self,
        _memory: &memory::AddressSpace,
        pending: PendingWrites,
        scopes: &[Range<u64>],
        prearmed: &residency::Intervals<()>,
    ) -> Result<Vec<Range<u64>>, BootFault> {
        let mut state = self.lock()?;
        if state.pending.is_some() {
            return Err(fault("nested NVN CPU authority transaction"));
        }
        let mut gaps = Vec::new();
        let has_prearmed = prearmed.any();
        for scope in scopes {
            for gap in state.guards.holes(scope) {
                if has_prearmed {
                    gaps.extend(prearmed.holes(&gap));
                } else {
                    gaps.push(gap);
                }
            }
        }
        state.pending = Some(pending);
        Ok(gaps)
    }

    pub(super) fn rollback(
        &self,
        memory: &memory::AddressSpace,
        armed: &[(Range<u64>, u64)],
    ) -> Result<(), BootFault> {
        // Pending still denies the write footprint while native guards release.
        Coherence::release_unsubmitted(memory, armed)?;
        self.lock()?.pending = None;
        Ok(())
    }

    pub(in crate::graphics::guest_memory) fn clear_direct_writes(
        &self,
        range: Range<u64>,
    ) -> Result<(), BootFault> {
        let mut state = self.lock()?;
        state.direct_writes.remove(range);
        Ok(())
    }

    pub(super) fn in_flight_direct_write(
        &self,
        address: u64,
        size: u64,
    ) -> Result<Option<nvn::Submission>, BootFault> {
        if size == 0 {
            return Ok(None);
        }
        let Some(end) = address.checked_add(size) else {
            return Ok(None);
        };
        let mut state = self.lock()?;
        if !state.direct_writes.any() {
            return Ok(None);
        }
        let mut newest: Option<nvn::Submission> = None;
        let mut saw_completed = false;
        for (receipt, _) in state.direct_writes.overlaps(address..end) {
            if receipt.0.completed().map_err(fault)? {
                saw_completed = true;
            } else if newest
                .as_ref()
                .is_none_or(|prev| receipt.0.value() > prev.value())
            {
                newest = Some(receipt.0.clone());
            }
        }
        if saw_completed {
            state.direct_writes.prune_known_complete();
        }
        Ok(newest)
    }

    pub(in crate::graphics::guest_memory) fn has_in_flight_direct_write(
        &self,
        address: u64,
        size: u64,
    ) -> Result<bool, BootFault> {
        Ok(self.in_flight_direct_write(address, size)?.is_some())
    }

    pub(super) fn record_direct_writes(
        &self,
        receipt: &nvn::Submission,
        direct_writes: Vec<CpuSpan>,
    ) -> Result<(), BootFault> {
        let mut state = self.lock()?;
        state.insert_direct_writes(receipt, direct_writes);
        Ok(())
    }

    pub(super) fn commit(
        &self,
        armed: Vec<(Range<u64>, u64)>,
        guards: Vec<Range<u64>>,
        receipt: &nvn::Submission,
        images: BTreeMap<u64, Vec<ImagePage>>,
        direct_writes: Vec<CpuSpan>,
    ) -> Result<(), BootFault> {
        let mut state = self.lock()?;
        let Some(pending) = state.pending.take() else {
            return Err(fault("missing NVN CPU authority transaction"));
        };
        for (span, generation) in armed {
            state.guards.set(span, generation);
        }
        // These are the exact sorted guard scopes of one accepted submission.
        // Publish its receipt in one splice, retaining all unguarded holes.
        state
            .versions
            .set_disjoint(&guards, WriteReceipt(receipt.clone()));
        state.raw.merge_overlay(pending.raw, |_| true);
        state.insert_direct_writes(receipt, direct_writes);
        for (page, recorded) in images {
            let row = state.images.entry(page).or_default();
            for image in recorded {
                if !row.iter().any(|old| old.read.key == image.read.key) {
                    row.push(image);
                }
            }
        }
        state.preserving = residency::Intervals::default();
        Ok(())
    }
}

impl State {
    fn insert_direct_writes(&mut self, receipt: &nvn::Submission, direct_writes: Vec<CpuSpan>) {
        self.direct_writes.push_batch(receipt, direct_writes);
    }

    /// The broker can nominate neighbours. Only the same current guard and
    /// original writer may widen an observation beyond its faulting page.
    pub(super) fn native_fault_scope(
        &self,
        page: memory::CpuGuardFault,
    ) -> Result<Range<u64>, BootFault> {
        let address = page.address;
        let first = add(address, PAGE_SIZE)?;
        let limit = add(address, page.max_bytes)?;
        let Some((span, generation)) = self.guards.overlaps(address..limit).next() else {
            return Ok(address..first);
        };
        if span.start != address || *generation != page.generation {
            return Ok(address..first);
        }
        let Some((written, _)) = self.versions.overlaps(address..span.end).next() else {
            return Ok(address..first);
        };
        if written.start != address {
            return Ok(address..first);
        }
        let window = memory::CpuGuardFault::OBSERVATION_WINDOW_BYTES;
        let mut end = written.end;
        if end - address > window {
            // Widen a stream only for one contiguous staged raw source.
            let raw_end = self
                .raw
                .overlaps(address..end)
                .next()
                .filter(|(raw, owner)| {
                    raw.start == address
                        && owner.0.has_mapped_raw()
                        && !owner.0.direct_publication(false)
                })
                .map_or(address, |(raw, _)| raw.end / PAGE_SIZE * PAGE_SIZE);
            let image_start = self
                .images
                .range(address..end)
                .find(|(_, entries)| !entries.is_empty())
                .map_or(end, |(&page, _)| page);
            end = raw_end.min(image_start).max(address + window);
        }
        Ok(address..end)
    }

    pub(super) fn pending_publication_overlap(&self, page: Range<u64>) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.overlaps(page.clone()))
            || self.preserving.overlaps(page).next().is_some()
    }

    // The native guard is page-wide; SDK values can be strictly smaller.
    pub(super) fn canonical_operand(&self, address: u64, size: u64) -> bool {
        let page = address & !(PAGE_SIZE - 1);
        let Some(end) = address.checked_add(size) else {
            return false;
        };
        if size == 0 || end - page > PAGE_SIZE {
            return false;
        }
        self.guards.at(page).is_some()
            && !self.unpublished_operand(address..end)
            && self.raw.overlaps(address..end).next().is_none()
            && !self.image_operand(page, address..end)
    }

    pub(super) fn unpublished_operand(&self, range: Range<u64>) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.overlaps(range.clone()))
            || self.preserving.overlaps(range).next().is_some()
    }

    pub(super) fn image_operand(&self, page: u64, range: Range<u64>) -> bool {
        self.images.get(&page).is_some_and(|row| {
            row.iter().any(|image| {
                image
                    .parts
                    .iter()
                    .any(|part| part.cpu.start < range.end && range.start < part.cpu.end)
            })
        })
    }

    fn image_parts(&self, range: &Range<u64>) -> impl Iterator<Item = &Range<u64>> {
        let first_page = range.start & !(PAGE_SIZE - 1);
        self.images
            .range(first_page..range.end)
            .flat_map(|(_, row)| row)
            .flat_map(|image| image.parts.iter())
            .map(|part| &part.cpu)
    }

    pub(super) fn image_import_conflicts(&self, range: &Range<u64>, direct: bool) -> bool {
        self.raw.any_overlap(range.clone())
            || self.unpublished_operand(range.clone())
            || self
                .image_parts(range)
                .any(|part| part.start < range.end && range.start < part.end)
            || direct && self.direct_writes.overlaps(range.clone()).next().is_some()
    }

    pub(super) fn direct_flush_gaps(
        &self,
        range: Range<u64>,
    ) -> smallvec::SmallVec<[Range<u64>; 2]> {
        let mut excluded = residency::Intervals::default();
        for part in self.image_parts(&range) {
            excluded.set(part.clone(), ());
        }
        if let Some(pending) = &self.pending {
            for (part, _) in pending.raw.overlaps(range.clone()) {
                excluded.set(part, ());
            }
            for (part, _) in pending.converted.overlaps(range.clone()) {
                excluded.set(part, ());
            }
        }
        for (part, _) in self.preserving.overlaps(range.clone()) {
            excluded.set(part, ());
        }
        // A flush is not a host observation of a GPU write. Keep every
        // unresolved receipt intact rather than polling its fault verdict.
        for (_, entry) in self.direct_writes.overlapping_pools(range.clone()) {
            let first = entry.ranges.partition_point(|r| r.end <= range.start);
            for part in entry.ranges[first..]
                .iter()
                .take_while(|r| r.start < range.end)
            {
                excluded.set(part.clone(), ());
            }
        }
        let mut gaps = smallvec::SmallVec::new();
        if excluded.any() {
            for gap in self.raw.holes(&range) {
                gaps.extend(excluded.holes(&gap));
            }
        } else {
            gaps.extend(self.raw.holes(&range));
        }
        gaps
    }
}
