//! Native instructions wait in the kernel until their canonical page is ready.
use std::cell::Cell;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use super::{MADV_DONTNEED, PAGE_SIZE, madvise};

mod broker;
pub(super) mod pages;
pub use broker::{CpuGuardBroker, CpuGuardOwner, CpuGuardProgress, CpuGuardWake};

#[derive(Clone, Copy, Debug)]
pub struct CpuGuardFault {
    pub offset: u16,
    pub tid: u32,
    pub address: u64,
    pub generation: u64,
    pub write: bool,
    /// Optional CPU observation limit within the original guard run, clipped
    /// before queued neighbouring events. This is no publication proof: the
    /// callback must also clip it to the same current physical producer.
    pub max_bytes: u64,
}

impl CpuGuardFault {
    pub const OBSERVATION_WINDOW_BYTES: u64 = 64 * PAGE_SIZE;
}

struct View {
    start: u64,
    end: u64,
    canonical: u64,
}

#[derive(Default)]
pub(super) struct State {
    generation: u64,
    pub(super) pages: pages::GuardedPages,
    pub(super) sync: super::synchronous::Synchronous,
    queued_faults: Weak<broker::EventQueue>,
    views: Vec<View>,
}

impl State {
    pub(super) fn overlaps(&self, start: u64, end: u64) -> bool {
        self.pages.overlaps(start, end)
    }

    pub(super) fn can_migrate(&self, start: u64, end: u64) -> bool {
        !self.overlaps(start, end)
            && self.queued_faults.upgrade().is_some_and(|queue| {
                queue
                    .unqueued_end(start, end)
                    .is_ok_and(|limit| limit == end)
            })
    }
}

#[derive(Clone, Copy)]
pub(super) struct FastRegion {
    pub start: u64,
    pub end: u64,
    pub canonical: Option<u64>,
    pub readable: bool,
    pub writable: bool,
    pub native: bool,
    pub watch: bool,
}

const MAX_READER_SLOTS: usize = 256;
const SLOT_WORDS: usize = MAX_READER_SLOTS / 64;

static USED_SLOTS: [AtomicU64; SLOT_WORDS] = [const { AtomicU64::new(0) }; SLOT_WORDS];
static NEXT_GUARD_ID: AtomicU64 = AtomicU64::new(1);

struct ThreadSlot(Option<usize>);

impl ThreadSlot {
    fn acquire() -> Self {
        for (word_idx, word) in USED_SLOTS.iter().enumerate() {
            let mut cur = word.load(Ordering::Relaxed);
            while cur != u64::MAX {
                let bit = (!cur).trailing_zeros() as usize;
                let mask = 1u64 << bit;
                match word.compare_exchange_weak(
                    cur,
                    cur | mask,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return Self(Some(word_idx * 64 + bit)),
                    Err(observed) => cur = observed,
                }
            }
        }
        Self(None)
    }
}

impl Drop for ThreadSlot {
    fn drop(&mut self) {
        if let Some(idx) = self.0 {
            let mask = 1u64 << (idx & 63);
            USED_SLOTS[idx >> 6].fetch_and(!mask, Ordering::Release);
        }
    }
}

#[derive(Clone, Copy)]
struct CachedRegion {
    guard_id: u64,
    regions_epoch: u64,
    region: FastRegion,
}

impl CachedRegion {
    const EMPTY: Self = Self {
        guard_id: 0,
        regions_epoch: 0,
        region: FastRegion {
            start: 0,
            end: 0,
            canonical: None,
            readable: false,
            writable: false,
            native: false,
            watch: false,
        },
    };
}

thread_local! {
    static READER_SLOT: ThreadSlot = ThreadSlot::acquire();
    static REGION_CACHE: Cell<[CachedRegion; 2]> = const { Cell::new([CachedRegion::EMPTY; 2]) };
}

#[repr(align(64))]
struct ReaderSlot(AtomicU64);

impl ReaderSlot {
    const fn new() -> Self {
        Self(AtomicU64::new(0))
    }
}

/// Immutable RCU snapshot read by `try_fast_read`, `try_fast_write`, and
/// `overlaps_fast` with zero cross-thread cache-line writes.
struct FastSnapshot {
    regions_epoch: u64,
    regions: Arc<[FastRegion]>,
    guarded: Arc<[(u64, u64)]>,
    guarded_min: u64,
    guarded_max: u64,
    coarse_buckets: [u64; 4],
    page_buckets: [u64; 4],
    watched: Arc<[(u64, u64)]>,
    watched_min: u64,
    watched_max: u64,
    pending_generations: Arc<[(u64, u64)]>,
    pending_min: u64,
    pending_max: u64,
}

impl Default for FastSnapshot {
    fn default() -> Self {
        Self {
            regions_epoch: 1,
            regions: Arc::from([]),
            guarded: Arc::from([]),
            guarded_min: u64::MAX,
            guarded_max: 0,
            coarse_buckets: [0; 4],
            page_buckets: [0; 4],
            watched: Arc::from([]),
            watched_min: u64::MAX,
            watched_max: 0,
            pending_generations: Arc::from([]),
            pending_min: u64::MAX,
            pending_max: 0,
        }
    }
}

impl FastSnapshot {
    #[inline]
    fn overlaps_sorted(runs: &[(u64, u64)], start: u64, end: u64) -> bool {
        if runs.is_empty() || start >= end {
            return false;
        }
        let idx = runs.partition_point(|&(_, hi)| hi <= start);
        runs.get(idx).is_some_and(|&(lo, _)| lo < end)
    }

    #[inline]
    fn covers_sorted(runs: &[(u64, u64)], start: u64, end: u64) -> bool {
        if runs.is_empty() || start >= end {
            return false;
        }
        let idx = runs.partition_point(|&(_, hi)| hi <= start);
        runs.get(idx)
            .is_some_and(|&(lo, hi)| lo <= start && end <= hi)
    }

    #[inline]
    fn overlaps_guarded(&self, start: u64, end: u64) -> bool {
        if !(self.guarded_min < self.guarded_max
            && start < self.guarded_max
            && end > self.guarded_min)
        {
            return false;
        }
        if !buckets_overlap(&self.coarse_buckets, start, end, 24)
            || !buckets_overlap(&self.page_buckets, start, end, 16)
        {
            return false;
        }
        Self::overlaps_sorted(&self.guarded, start, end)
    }

    #[inline]
    fn overlaps_watched(&self, start: u64, end: u64) -> bool {
        if !(self.watched_min < self.watched_max
            && start < self.watched_max
            && end > self.watched_min)
        {
            return false;
        }
        Self::overlaps_sorted(&self.watched, start, end)
    }

    #[inline]
    fn overlaps_pending_generations(&self, start: u64, end: u64) -> bool {
        if !(self.pending_min < self.pending_max
            && start < self.pending_max
            && end > self.pending_min)
        {
            return false;
        }
        Self::overlaps_sorted(&self.pending_generations, start, end)
    }

    #[inline]
    fn find_region_cached(&self, guard_id: u64, start: u64, end: u64) -> Option<FastRegion> {
        let epoch = self.regions_epoch;
        if let Ok(Some(region)) = REGION_CACHE.try_with(|cell| {
            let cache = cell.get();
            if cache[0].guard_id == guard_id
                && cache[0].regions_epoch == epoch
                && cache[0].region.start <= start
                && end <= cache[0].region.end
            {
                return Some(cache[0].region);
            }
            if cache[1].guard_id == guard_id
                && cache[1].regions_epoch == epoch
                && cache[1].region.start <= start
                && end <= cache[1].region.end
            {
                cell.set([cache[1], cache[0]]);
                return Some(cache[1].region);
            }
            None
        }) {
            return Some(region);
        }
        let region = self.find_region(start, end)?;
        let _ = REGION_CACHE.try_with(|cell| {
            let prev = cell.get()[0];
            cell.set([
                CachedRegion {
                    guard_id,
                    regions_epoch: epoch,
                    region,
                },
                prev,
            ]);
        });
        Some(region)
    }

    #[inline]
    fn find_region(&self, start: u64, end: u64) -> Option<FastRegion> {
        let idx = self.regions.partition_point(|r| r.end <= start);
        let region = *self.regions.get(idx)?;
        (region.start <= start && end <= region.end).then_some(region)
    }
}

struct FastWriter {
    epoch: u64,
    regions_epoch: u64,
    /// Sorted, disjoint committed guest regions (`ST_READ` or `ST_RW`).
    regions: Vec<FastRegion>,
    regions_arc: Arc<[FastRegion]>,
    /// Exact sorted, coalesced GPU-guarded page runs `(start, end)`.
    guarded: Vec<(u64, u64)>,
    guarded_arc: Arc<[(u64, u64)]>,
    guarded_bounds: (u64, u64),
    coarse_buckets: [u64; 4],
    page_buckets: [u64; 4],
    /// Sorted, coalesced page runs observed by CPU write/source stamps.
    watched: Vec<(u64, u64)>,
    watched_arc: Arc<[(u64, u64)]>,
    watched_bounds: (u64, u64),
    /// Conservative sorted, coalesced page runs covered by live COW generations.
    pending_generations: Vec<(u64, u64)>,
    pending_arc: Arc<[(u64, u64)]>,
    pending_bounds: (u64, u64),
}

impl Default for FastWriter {
    fn default() -> Self {
        Self {
            epoch: 1,
            regions_epoch: 1,
            regions: Vec::new(),
            regions_arc: Arc::from([]),
            guarded: Vec::new(),
            guarded_arc: Arc::from([]),
            guarded_bounds: (u64::MAX, 0),
            coarse_buckets: [0; 4],
            page_buckets: [0; 4],
            watched: Vec::new(),
            watched_arc: Arc::from([]),
            watched_bounds: (u64::MAX, 0),
            pending_generations: Vec::new(),
            pending_arc: Arc::from([]),
            pending_bounds: (u64::MAX, 0),
        }
    }
}

impl FastWriter {
    fn snapshot(&self) -> Box<FastSnapshot> {
        Box::new(FastSnapshot {
            regions_epoch: self.regions_epoch,
            regions: self.regions_arc.clone(),
            guarded: self.guarded_arc.clone(),
            guarded_min: self.guarded_bounds.0,
            guarded_max: self.guarded_bounds.1,
            coarse_buckets: self.coarse_buckets,
            page_buckets: self.page_buckets,
            watched: self.watched_arc.clone(),
            watched_min: self.watched_bounds.0,
            watched_max: self.watched_bounds.1,
            pending_generations: self.pending_arc.clone(),
            pending_min: self.pending_bounds.0,
            pending_max: self.pending_bounds.1,
        })
    }

    fn bounds_of(runs: &[(u64, u64)]) -> (u64, u64) {
        match (runs.first(), runs.last()) {
            (Some(&(lo, _)), Some(&(_, hi))) => (lo, hi),
            _ => (u64::MAX, 0),
        }
    }

    fn insert_run(runs: &mut Vec<(u64, u64)>, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let idx = runs.partition_point(|&(_, hi)| hi < start);
        if let Some(slot) = runs.get_mut(idx)
            && end >= slot.0
        {
            slot.0 = slot.0.min(start);
            slot.1 = slot.1.max(end);
            let mut next = idx + 1;
            while next < runs.len() && runs[next].0 <= runs[idx].1 {
                runs[idx].1 = runs[idx].1.max(runs[next].1);
                next += 1;
            }
            if next > idx + 1 {
                runs.drain(idx + 1..next);
            }
        } else {
            runs.insert(idx, (start, end));
        }
    }

    fn insert_watched(&mut self, start: u64, end: u64) {
        Self::insert_run(&mut self.watched, start, end);
        self.watched_bounds = Self::bounds_of(&self.watched);
        self.watched_arc = Arc::from(self.watched.as_slice());
    }

    fn remove_region(&mut self, start: u64, end: u64) {
        if start >= end || self.regions.is_empty() {
            return;
        }
        let mut i = self.regions.partition_point(|r| r.end <= start);
        while i < self.regions.len() && self.regions[i].start < end {
            let r = self.regions[i];
            if r.start < start && r.end > end {
                let right = FastRegion {
                    start: end,
                    canonical: r.canonical.map(|c| c + (end - r.start)),
                    ..r
                };
                self.regions[i].end = start;
                self.regions.insert(i + 1, right);
                break;
            } else if r.start < start {
                self.regions[i].end = start;
                i += 1;
            } else if r.end > end {
                self.regions[i].canonical = r.canonical.map(|c| c + (end - r.start));
                self.regions[i].start = end;
                break;
            } else {
                self.regions.remove(i);
            }
        }
    }

    fn set_region(&mut self, region: FastRegion) {
        if region.start >= region.end {
            return;
        }
        self.remove_region(region.start, region.end);
        let idx = self.regions.partition_point(|r| r.start < region.start);
        self.regions.insert(idx, region);
        // Coalesce with right neighbor if adjacent with matching attributes & contiguous canonical.
        if idx + 1 < self.regions.len() && Self::can_merge(self.regions[idx], self.regions[idx + 1])
        {
            self.regions[idx].end = self.regions[idx + 1].end;
            self.regions.remove(idx + 1);
        }
        // Coalesce with left neighbor.
        if idx > 0 && Self::can_merge(self.regions[idx - 1], self.regions[idx]) {
            self.regions[idx - 1].end = self.regions[idx].end;
            self.regions.remove(idx);
        }
    }

    fn commit_regions(&mut self) {
        self.regions_epoch = self.regions_epoch.wrapping_add(1).max(1);
        self.regions_arc = Arc::from(self.regions.as_slice());
    }

    fn can_merge(left: FastRegion, right: FastRegion) -> bool {
        left.end == right.start
            && left.readable == right.readable
            && left.writable == right.writable
            && left.native == right.native
            && left.watch == right.watch
            && match (left.canonical, right.canonical) {
                (None, None) => true,
                (Some(lc), Some(rc)) => lc + (left.end - left.start) == rc,
                _ => false,
            }
    }
}

#[inline]
fn buckets_overlap(buckets: &[u64; 4], start: u64, end: u64, shift: u32) -> bool {
    if start >= end {
        return false;
    }
    let first = start >> shift;
    let last = (end - 1) >> shift;
    if first == last {
        let idx = (first & 255) as usize;
        return (buckets[idx >> 6] & (1u64 << (idx & 63))) != 0;
    }
    if last - first >= 255 {
        return (buckets[0] | buckets[1] | buckets[2] | buckets[3]) != 0;
    }
    for b in first..=last {
        let idx = (b & 255) as usize;
        if (buckets[idx >> 6] & (1u64 << (idx & 63))) != 0 {
            return true;
        }
    }
    false
}

fn runs_16m_buckets(runs: &[(u64, u64)]) -> [u64; 4] {
    let mut mask = [0u64; 4];
    for &(lo, hi) in runs {
        if lo >= hi {
            continue;
        }
        let first = lo >> 24;
        let last = (hi - 1) >> 24;
        if last - first >= 255 {
            return [u64::MAX; 4];
        }
        for b in first..=last {
            let idx = (b & 255) as usize;
            mask[idx >> 6] |= 1u64 << (idx & 63);
        }
    }
    mask
}

struct FastReadGuard<'a> {
    slot: &'a AtomicU64,
    snap: &'a FastSnapshot,
}

impl Drop for FastReadGuard<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.slot.store(0, Ordering::Release);
    }
}

struct Inner {
    guard_id: u64,
    fd: OwnedFd,
    sync_fd: OwnedFd,
    state: Mutex<State>,
    fast_writer: Mutex<FastWriter>,
    fast_current: AtomicPtr<FastSnapshot>,
    fast_epoch: AtomicU64,
    slot_hwm: AtomicUsize,
    reader_slots: Box<[ReaderSlot; MAX_READER_SLOTS]>,
    running: AtomicBool,
    has_pending_generations: AtomicBool,
    has_cpu_source_receipts: AtomicBool,
    bounds_seq: AtomicU64,
    min_page: AtomicU64,
    max_page_end: AtomicU64,
    coarse_buckets: [AtomicU64; 4],
    page_buckets: [AtomicU64; 4],
}

impl Drop for Inner {
    fn drop(&mut self) {
        let ptr = self.fast_current.load(Ordering::Relaxed);
        if !ptr.is_null() {
            // SAFETY: `Inner` owns the published `Box<FastSnapshot>` exclusively on drop.
            unsafe {
                drop(Box::from_raw(ptr));
            }
        }
    }
}

/// Shared control for the address space's one synchronous native-fault broker.
#[derive(Clone)]
pub struct CpuGuard(Arc<Inner>);

impl CpuGuard {
    pub(super) fn new(fd: OwnedFd, sync_fd: OwnedFd) -> Self {
        let initial = Box::into_raw(Box::new(FastSnapshot::default()));
        Self(Arc::new(Inner {
            guard_id: NEXT_GUARD_ID.fetch_add(1, Ordering::Relaxed),
            fd,
            sync_fd,
            state: Mutex::new(State::default()),
            fast_writer: Mutex::new(FastWriter::default()),
            fast_current: AtomicPtr::new(initial),
            fast_epoch: AtomicU64::new(1),
            slot_hwm: AtomicUsize::new(0),
            reader_slots: Box::new([const { ReaderSlot::new() }; MAX_READER_SLOTS]),
            running: AtomicBool::new(false),
            has_pending_generations: AtomicBool::new(false),
            has_cpu_source_receipts: AtomicBool::new(false),
            bounds_seq: AtomicU64::new(0),
            min_page: AtomicU64::new(u64::MAX),
            max_page_end: AtomicU64::new(0),
            coarse_buckets: [const { AtomicU64::new(0) }; 4],
            page_buckets: [const { AtomicU64::new(0) }; 4],
        }))
    }

    /// Enter a lock-free RCU read section on this thread's private cache-line slot.
    /// Returns `None` if all 256 slots are simultaneously live or during TLS teardown,
    /// in which case callers safely fall back to `AddressSpace`.
    #[inline]
    fn enter_fast_read(&self) -> Option<FastReadGuard<'_>> {
        let idx = READER_SLOT.try_with(|s| s.0).ok()??;
        let inner = &*self.0;
        if idx + 1 > inner.slot_hwm.load(Ordering::Relaxed) {
            inner.slot_hwm.fetch_max(idx + 1, Ordering::Relaxed);
        }
        let slot = &inner.reader_slots[idx].0;
        debug_assert_eq!(slot.load(Ordering::Relaxed), 0);
        let epoch = inner.fast_epoch.load(Ordering::Acquire);
        slot.store(epoch, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::SeqCst);
        let ptr = inner.fast_current.load(Ordering::Acquire);
        // SAFETY: `fast_current` always points to a live `FastSnapshot` that
        // cannot be reclaimed until `slot` is cleared to 0 after `fence(SeqCst)`.
        let snap = unsafe { &*ptr };
        Some(FastReadGuard { slot, snap })
    }

    /// Wait until every in-flight reader observing an epoch `< target_epoch` has exited.
    fn drain_readers(&self, target_epoch: u64) {
        std::sync::atomic::fence(Ordering::SeqCst);
        let hwm = self.0.slot_hwm.load(Ordering::Acquire);
        for slot in &self.0.reader_slots[..hwm] {
            let mut spins = 0u32;
            loop {
                let observed = slot.0.load(Ordering::Acquire);
                if observed == 0 || observed >= target_epoch {
                    break;
                }
                spins += 1;
                if spins < 64 {
                    std::hint::spin_loop();
                } else {
                    std::thread::yield_now();
                }
            }
        }
    }

    fn publish_snapshot(&self, writer: &mut FastWriter) {
        let new_epoch = writer.epoch + 1;
        writer.epoch = new_epoch;
        let new_ptr = Box::into_raw(writer.snapshot());
        let old_ptr = self.0.fast_current.swap(new_ptr, Ordering::AcqRel);
        self.0.fast_epoch.store(new_epoch, Ordering::Release);
        self.drain_readers(new_epoch);
        // SAFETY: `drain_readers(new_epoch)` proved no reader holds `old_ptr`.
        unsafe {
            drop(Box::from_raw(old_ptr));
        }
    }

    #[inline]
    pub(super) fn has_pending_generations(&self) -> bool {
        self.0.has_pending_generations.load(Ordering::Acquire)
    }

    #[inline]
    pub(super) fn set_has_pending_generations(&self, active: bool) {
        self.0
            .has_pending_generations
            .store(active, Ordering::Release);
    }

    #[inline]
    pub(super) fn has_cpu_source_receipts(&self) -> bool {
        self.0.has_cpu_source_receipts.load(Ordering::Acquire)
    }

    #[inline]
    pub(super) fn set_has_cpu_source_receipts(&self, active: bool) {
        self.0
            .has_cpu_source_receipts
            .store(active, Ordering::Release);
    }

    /// Linearizability barrier draining any concurrent `try_fast_read` / `try_fast_write` readers.
    #[inline]
    pub(super) fn sync_fast_readers(&self) {
        let mut writer = self.0.fast_writer.lock().unwrap_or_else(|e| e.into_inner());
        let new_epoch = writer.epoch + 1;
        writer.epoch = new_epoch;
        self.0.fast_epoch.store(new_epoch, Ordering::Release);
        self.drain_readers(new_epoch);
    }

    pub(super) fn set_fast_region(&self, region: FastRegion) {
        let mut writer = self.0.fast_writer.lock().unwrap_or_else(|e| e.into_inner());
        writer.set_region(region);
        writer.commit_regions();
        self.publish_snapshot(&mut writer);
    }

    pub(super) fn remove_fast_region(&self, start: u64, end: u64) {
        let mut writer = self.0.fast_writer.lock().unwrap_or_else(|e| e.into_inner());
        writer.remove_region(start, end);
        writer.commit_regions();
        self.publish_snapshot(&mut writer);
    }

    pub(super) fn clear_fast_regions(&self) {
        let mut writer = self.0.fast_writer.lock().unwrap_or_else(|e| e.into_inner());
        writer.regions.clear();
        writer.commit_regions();
        self.publish_snapshot(&mut writer);
    }

    pub(super) fn mark_watched_range(&self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        if let Some(guard) = self.enter_fast_read()
            && FastSnapshot::covers_sorted(&guard.snap.watched, start, end)
        {
            return;
        }
        let mut writer = self.0.fast_writer.lock().unwrap_or_else(|e| e.into_inner());
        if FastSnapshot::covers_sorted(&writer.watched, start, end) {
            return;
        }
        writer.insert_watched(start, end);
        self.publish_snapshot(&mut writer);
    }

    /// Publish page ranges belonging to newly captured COW generations.
    /// Draining readers also establishes the linearizability cut before capture returns.
    pub(super) fn publish_pending_generations(&self, ranges: &[(u64, u64)], reset: bool) {
        let mut writer = self.0.fast_writer.lock().unwrap_or_else(|e| e.into_inner());
        if reset {
            writer.pending_generations.clear();
        }
        for &(lo, hi) in ranges {
            FastWriter::insert_run(&mut writer.pending_generations, lo, hi);
        }
        writer.pending_bounds = FastWriter::bounds_of(&writer.pending_generations);
        writer.pending_arc = Arc::from(writer.pending_generations.as_slice());
        self.set_has_pending_generations(!writer.pending_generations.is_empty());
        self.publish_snapshot(&mut writer);
    }

    pub(super) fn clear_pending_generations(&self) {
        let mut writer = self.0.fast_writer.lock().unwrap_or_else(|e| e.into_inner());
        writer.pending_generations.clear();
        writer.pending_bounds = (u64::MAX, 0);
        writer.pending_arc = Arc::from([]);
        self.set_has_pending_generations(false);
        self.publish_snapshot(&mut writer);
    }

    #[inline]
    pub(super) fn overlaps_pending_generations_fast(&self, address: u64, size: u64) -> bool {
        if size == 0 || !self.has_pending_generations() {
            return false;
        }
        let Ok((page_start, page_end)) = span(address, size) else {
            return true;
        };
        let Some(guard) = self.enter_fast_read() else {
            return true;
        };
        guard
            .snap
            .overlaps_pending_generations(page_start, page_end)
    }

    #[inline]
    pub(super) fn publish_bounds(&self, pages: &pages::GuardedPages) {
        let (min, max) = pages.bounds();
        let mut writer = self.0.fast_writer.lock().unwrap_or_else(|e| e.into_inner());
        let page_buckets = pages.copy_coalesced_runs(&mut writer.guarded);
        let coarse_buckets = runs_16m_buckets(&writer.guarded);
        writer.guarded_bounds = (min, max);
        writer.page_buckets = page_buckets;
        writer.coarse_buckets = coarse_buckets;
        writer.guarded_arc = Arc::from(writer.guarded.as_slice());

        let new_epoch = writer.epoch + 1;
        writer.epoch = new_epoch;
        let new_ptr = Box::into_raw(writer.snapshot());
        let old_ptr = self.0.fast_current.swap(new_ptr, Ordering::AcqRel);
        self.0.fast_epoch.store(new_epoch, Ordering::Release);

        let seq = self.0.bounds_seq.load(Ordering::Relaxed);
        self.0
            .bounds_seq
            .store(seq.wrapping_add(1), Ordering::Release);
        std::sync::atomic::fence(Ordering::Release);
        self.0.min_page.store(min, Ordering::Relaxed);
        self.0.max_page_end.store(max, Ordering::Relaxed);
        for i in 0..4 {
            self.0.coarse_buckets[i].store(coarse_buckets[i], Ordering::Relaxed);
            self.0.page_buckets[i].store(page_buckets[i], Ordering::Relaxed);
        }
        self.0
            .bounds_seq
            .store(seq.wrapping_add(2), Ordering::Release);

        self.drain_readers(new_epoch);
        // SAFETY: `drain_readers(new_epoch)` proved no reader holds `old_ptr`.
        unsafe {
            drop(Box::from_raw(old_ptr));
        }
    }

    pub(super) fn state(&self) -> io::Result<std::sync::MutexGuard<'_, State>> {
        self.0
            .state
            .lock()
            .map_err(|_| io::Error::other("native CPU guard poisoned"))
    }

    pub(super) fn try_state(&self) -> Option<std::sync::MutexGuard<'_, State>> {
        self.0.state.try_lock().ok()
    }

    pub(crate) fn read_generation_usage(&self) -> Option<(u64, u64)> {
        self.try_state().map(|state| state.sync.generation_usage())
    }

    pub(super) fn check_healthy(&self) -> io::Result<()> {
        if self.0.state.is_poisoned() {
            return Err(io::Error::other("native CPU guard poisoned"));
        }
        Ok(())
    }

    pub(super) fn invalidate_source_receipts(&self, start: u64, end: u64, reason: &'static str) {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .sync
            .invalidate_source_receipts_for(start, end, reason);
    }

    pub(super) fn fd(&self, synchronous: bool) -> std::os::fd::RawFd {
        if synchronous {
            self.0.sync_fd.as_raw_fd()
        } else {
            self.0.fd.as_raw_fd()
        }
    }

    pub(super) fn add_view(&self, start: u64, len: u64, canonical: u64) -> io::Result<()> {
        self.state()?.views.push(View {
            start,
            end: start + len,
            canonical,
        });
        Ok(())
    }

    pub(super) fn remove_view(&self, start: u64) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(index) = state.views.iter().position(|view| view.start == start) {
            let end = state.views.remove(index).end;
            state.sync.invalidate_source_receipts(start, end);
            state.pages.remove(start, end);
            self.publish_bounds(&state.pages);
        }
    }

    /// AddressSpace owns the pre-revocation harvest and epoch invalidation.
    pub(super) fn arm_new_pages(&self, address: u64, size: u64) -> io::Result<(u64, Vec<u64>)> {
        if !self.0.running.load(Ordering::Acquire) {
            return Err(io::Error::other("native CPU guard broker is not running"));
        }
        let (start, end) = span(address, size)?;
        let mut state = self.state()?;
        let view = state
            .views
            .iter()
            .find(|v| start >= v.start && end <= v.end)
            .ok_or_else(|| io::Error::other("native CPU guard requires registered shared pages"))?;
        // A minor fault needs an existing shmem page. Allocate through the
        // canonical view first, without touching or changing guest bytes.
        let newly_revoked: Vec<_> = state
            .pages
            .gaps(start, end)
            .flat_map(|(lo, hi)| (lo..hi).step_by(PAGE_SIZE as usize))
            .collect();
        for &page in &newly_revoked {
            unsafe {
                std::ptr::read_volatile((view.canonical + page - view.start) as *const u8);
            }
        }
        let generation = state
            .generation
            .checked_add(1)
            .ok_or_else(|| io::Error::other("native CPU guard generation exhausted"))?;
        state.generation = generation;
        state
            .sync
            .invalidate_source_receipts_for(start, end, "gpu-guard");
        state.pages.assign(start, end, generation);
        self.publish_bounds(&state.pages);
        let mut index = 0;
        while index < newly_revoked.len() {
            let first = newly_revoked[index];
            let mut limit = first + PAGE_SIZE;
            index += 1;
            while index < newly_revoked.len() && newly_revoked[index] == limit {
                limit += PAGE_SIZE;
                index += 1;
            }
            if unsafe { madvise(first as *mut _, (limit - first) as usize, MADV_DONTNEED) } != 0 {
                // Revocation may already have discarded earlier dirty PTEs.
                // There is no safe partial-arm recovery or assumed-clean retry.
                eprintln!(
                    "memory: native GPU page revocation failed: {}",
                    io::Error::last_os_error()
                );
                std::process::abort();
            }
            state.sync.pages_revoked(first, limit);
        }
        Ok((generation, newly_revoked))
    }

    /// Release only the still-current ownership generation. Newer producers
    /// retain their guard. Publication must finish before this method is called.
    pub fn release(&self, address: u64, size: u64, generation: u64) -> io::Result<bool> {
        let (start, end) = span(address, size)?;
        let mut state = self.state()?;
        if end - start > PAGE_SIZE
            && state
                .pages
                .generation_run(start)
                .is_some_and(|(_, limit, active)| active == generation && limit >= end)
        {
            let State { pages, sync, .. } = &mut *state;
            for (mut at, limit, synchronous) in sync.spans(start, end) {
                while at < limit {
                    let mapped =
                        super::guard_linux::resume_run(self.fd(synchronous), at, limit - at)?;
                    pages.remove(at, at + mapped);
                    at += mapped;
                }
            }
            self.publish_bounds(&state.pages);
            return Ok(true);
        }
        let mut complete = true;
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            match state.pages.generation(page) {
                Some(current) if current == generation => {
                    super::guard_linux::resume(self.fd(state.sync.contains(page)), page)?;
                    state.pages.remove(page, page + PAGE_SIZE);
                }
                Some(_) => complete = false,
                None => {}
            }
        }
        self.publish_bounds(&state.pages);
        Ok(complete)
    }

    /// Lock-free conservative bounding-box + 16 MiB coarse + 64 KiB fine bucket filter.
    /// Returns `false` only when `[address, address + size)` is proven disjoint
    /// from all guarded pages.
    #[inline]
    pub fn may_overlap_fast(&self, address: u64, size: u64) -> bool {
        if size == 0 {
            return false;
        }
        let Ok((start, end)) = span(address, size) else {
            return true;
        };
        let seq1 = self.0.bounds_seq.load(Ordering::Acquire);
        if seq1 & 1 != 0 {
            return true;
        }
        let min = self.0.min_page.load(Ordering::Relaxed);
        let max = self.0.max_page_end.load(Ordering::Relaxed);
        let c0 = self.0.coarse_buckets[0].load(Ordering::Relaxed);
        let c1 = self.0.coarse_buckets[1].load(Ordering::Relaxed);
        let c2 = self.0.coarse_buckets[2].load(Ordering::Relaxed);
        let c3 = self.0.coarse_buckets[3].load(Ordering::Relaxed);
        let b0 = self.0.page_buckets[0].load(Ordering::Relaxed);
        let b1 = self.0.page_buckets[1].load(Ordering::Relaxed);
        let b2 = self.0.page_buckets[2].load(Ordering::Relaxed);
        let b3 = self.0.page_buckets[3].load(Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Acquire);
        let seq2 = self.0.bounds_seq.load(Ordering::Relaxed);
        if seq1 != seq2 {
            return true;
        }
        if !(min < max && start < max && end > min) {
            return false;
        }
        buckets_overlap(&[c0, c1, c2, c3], start, end, 24)
            && buckets_overlap(&[b0, b1, b2, b3], start, end, 16)
    }

    /// Exact overlap check without locking `AddressSpace` or `CpuGuard::state`:
    /// tries lock-free seqlock filter first, then per-thread RCU snapshot.
    #[inline]
    pub fn overlaps_fast(&self, address: u64, size: u64) -> bool {
        if !self.may_overlap_fast(address, size) {
            return false;
        }
        let Ok((start, end)) = span(address, size) else {
            return true;
        };
        let Some(guard) = self.enter_fast_read() else {
            return true;
        };
        guard.snap.overlaps_guarded(start, end)
    }

    /// Lock-free RCU direct canonical guest read bypassing `SharedSpace`.
    /// Returns `true` if the full read completed safely, or `false` to fall back to `AddressSpace`.
    #[inline]
    pub fn try_fast_read(&self, address: u64, out: &mut [u8]) -> bool {
        if out.is_empty() {
            return true;
        }
        let size = out.len() as u64;
        let Some(end) = address.checked_add(size) else {
            return false;
        };
        let Ok((page_start, page_end)) = span(address, size) else {
            return false;
        };
        let Some(guard) = self.enter_fast_read() else {
            return false;
        };
        let snap = guard.snap;
        if snap.overlaps_guarded(page_start, page_end) {
            return false;
        }
        let Some(region) = snap.find_region_cached(self.0.guard_id, address, end) else {
            return false;
        };
        if !region.readable {
            return false;
        }
        let src = if region.native {
            let Some(canon) = region.canonical else {
                return false;
            };
            canon + (address - region.start)
        } else {
            address
        };
        unsafe { super::cpu_io::atomic_read_bytes(src, out) };
        true
    }

    /// Lock-free RCU direct canonical guest write bypassing `SharedSpace`
    /// and `record_write_pages` when unguarded and outside watched / pending-generation ranges.
    /// Returns `true` if the full write completed safely, or `false` to fall back to `AddressSpace`.
    #[inline]
    pub fn try_fast_write(&self, address: u64, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let size = data.len() as u64;
        let Some(end) = address.checked_add(size) else {
            return false;
        };
        let Ok((page_start, page_end)) = span(address, size) else {
            return false;
        };
        let Some(guard) = self.enter_fast_read() else {
            return false;
        };
        let snap = guard.snap;
        if snap.overlaps_guarded(page_start, page_end)
            || snap.overlaps_pending_generations(page_start, page_end)
            || snap.overlaps_watched(page_start, page_end)
        {
            return false;
        }
        let Some(region) = snap.find_region_cached(self.0.guard_id, address, end) else {
            return false;
        };
        if !region.writable {
            return false;
        }
        let dst = if region.native {
            let Some(canon) = region.canonical else {
                return false;
            };
            canon + (address - region.start)
        } else {
            address
        };
        unsafe { super::cpu_io::atomic_write_bytes(dst, data) };
        true
    }

    /// Lock-free RCU single-lookup canonical little-endian read-modify-write
    /// (`width <= 8`) bypassing `SharedSpace` when unguarded and outside
    /// watched / pending-generation ranges.
    #[inline]
    pub fn try_fast_update_le(
        &self,
        address: u64,
        width: usize,
        update: impl FnOnce(u64) -> u64,
    ) -> bool {
        if width == 0 {
            return true;
        }
        if width > 8 {
            return false;
        }
        let size = width as u64;
        let Some(end) = address.checked_add(size) else {
            return false;
        };
        let Ok((page_start, page_end)) = span(address, size) else {
            return false;
        };
        let Some(guard) = self.enter_fast_read() else {
            return false;
        };
        let snap = guard.snap;
        if snap.overlaps_guarded(page_start, page_end)
            || snap.overlaps_pending_generations(page_start, page_end)
            || snap.overlaps_watched(page_start, page_end)
        {
            return false;
        }
        let Some(region) = snap.find_region_cached(self.0.guard_id, address, end) else {
            return false;
        };
        if !region.readable || !region.writable {
            return false;
        }
        let target = if region.native {
            let Some(canon) = region.canonical else {
                return false;
            };
            canon + (address - region.start)
        } else {
            address
        };
        let mut raw = [0u8; 8];
        unsafe { super::cpu_io::atomic_read_bytes(target, &mut raw[..width]) };
        let next = update(u64::from_le_bytes(raw)).to_le_bytes();
        unsafe { super::cpu_io::atomic_write_bytes(target, &next[..width]) };
        true
    }

    pub fn overlaps(&self, address: u64, size: u64) -> bool {
        if !self.may_overlap_fast(address, size) {
            return false;
        }
        let Ok((start, end)) = span(address, size) else {
            return true;
        };
        self.state()
            .map_or(true, |state| state.pages.overlaps(start, end))
    }

    pub fn is_active(&self) -> bool {
        self.0.running.load(Ordering::Acquire)
    }

    pub fn generation(&self, address: u64) -> Option<u64> {
        self.state()
            .expect("native CPU guard registry poisoned")
            .pages
            .generation(address & !(PAGE_SIZE - 1))
    }

    /// A contiguous guard run at the current cut. This describes PTE
    /// ownership, not CPU readability or a buffer producer's completion.
    pub fn generation_run(&self, address: u64) -> Option<(u64, u64, u64)> {
        self.state()
            .expect("native CPU guard registry poisoned")
            .pages
            .generation_run(address & !(PAGE_SIZE - 1))
    }

    pub(crate) fn prepare_cpu_read(&self, address: u64, size: u64) -> io::Result<()> {
        let (start, end) = span(address, size)?;
        let state = self.state()?;
        if state.pages.overlaps(start, end) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "CPU read still GPU-owned",
            ));
        }
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            if let Some(view) = state
                .views
                .iter()
                .find(|view| page >= view.start && page < view.end)
            {
                // Canonical captures can populate shmem before the guest ever
                // touches it. USER_MODE_ONLY cannot service that minor fault
                // inside process_vm_readv. Instantiate its guest PTE explicitly
                // only after checking that no GPU owner guards this page.
                unsafe {
                    std::ptr::read_volatile((view.canonical + page - view.start) as *const u8);
                }
                super::guard_linux::resume(self.fd(state.sync.contains(page)), page)?;
            }
        }
        Ok(())
    }

    /// Host writes cannot wait for their own WP event under AddressSpace.
    /// Preserve generations first, then install only CPU-admitted guest PTEs.
    pub(crate) fn prepare_cpu_write(&self, address: u64, size: u64) -> io::Result<()> {
        let (start, end) = span(address, size)?;
        let mut state = self.state()?;
        if state.pages.overlaps(start, end) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "CPU write still GPU-owned",
            ));
        }
        state.sync.before_write(self.fd(true), address, size)?;
        if self.has_pending_generations() && state.sync.generations_empty() {
            self.clear_pending_generations();
        }
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            if let Some(view) = state
                .views
                .iter()
                .find(|view| page >= view.start && page < view.end)
            {
                unsafe {
                    std::ptr::read_volatile((view.canonical + page - view.start) as *const u8);
                }
                if state.sync.contains(page) {
                    super::guard_linux::resume_write(self.fd(true), page)?;
                } else {
                    super::guard_linux::resume(self.fd(false), page)?;
                }
            }
        }
        Ok(())
    }
}

fn span(address: u64, size: u64) -> io::Result<(u64, u64)> {
    let end = address
        .checked_add(size)
        .and_then(|n| n.checked_add(PAGE_SIZE - 1))
        .map(|n| n & !(PAGE_SIZE - 1))
        .ok_or_else(|| io::Error::other("native guard range overflow"))?;
    if size == 0 {
        return Err(io::Error::other("empty native guard range"));
    }
    Ok((address & !(PAGE_SIZE - 1), end))
}
