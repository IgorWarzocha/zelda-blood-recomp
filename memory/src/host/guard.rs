//! Native instructions wait in the kernel until their canonical page is ready.
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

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

#[derive(Default)]
struct FastMap {
    /// Sorted, disjoint committed guest regions (`ST_READ` or `ST_RW`).
    regions: Vec<FastRegion>,
    /// Exact sorted, coalesced GPU-guarded page runs `(start, end)`.
    guarded: Vec<(u64, u64)>,
    /// Sorted, coalesced page runs observed by CPU write/source stamps.
    watched: Vec<(u64, u64)>,
    /// Conservative sorted, coalesced page runs covered by live COW generations.
    pending_generations: Vec<(u64, u64)>,
}

impl FastMap {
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
        Self::overlaps_sorted(&self.guarded, start, end)
    }

    #[inline]
    fn overlaps_watched(&self, start: u64, end: u64) -> bool {
        Self::overlaps_sorted(&self.watched, start, end)
    }

    #[inline]
    fn overlaps_pending_generations(&self, start: u64, end: u64) -> bool {
        Self::overlaps_sorted(&self.pending_generations, start, end)
    }

    fn find_region(&self, start: u64, end: u64) -> Option<FastRegion> {
        let idx = self.regions.partition_point(|r| r.end <= start);
        let region = *self.regions.get(idx)?;
        (region.start <= start && end <= region.end).then_some(region)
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
fn range_64k_buckets(start: u64, end: u64) -> [u64; 4] {
    if start >= end {
        return [0; 4];
    }
    let first = start >> 16;
    let last = (end - 1) >> 16;
    if last - first >= 255 {
        return [u64::MAX; 4];
    }
    let mut mask = [0u64; 4];
    for b in first..=last {
        let idx = (b & 255) as usize;
        mask[idx >> 6] |= 1u64 << (idx & 63);
    }
    mask
}

struct Inner {
    fd: OwnedFd,
    sync_fd: OwnedFd,
    state: Mutex<State>,
    fast_map: RwLock<FastMap>,
    running: AtomicBool,
    has_pending_generations: AtomicBool,
    has_cpu_source_receipts: AtomicBool,
    bounds_seq: AtomicU64,
    min_page: AtomicU64,
    max_page_end: AtomicU64,
    page_buckets: [AtomicU64; 4],
}

/// Shared control for the address space's one synchronous native-fault broker.
#[derive(Clone)]
pub struct CpuGuard(Arc<Inner>);

impl CpuGuard {
    pub(super) fn new(fd: OwnedFd, sync_fd: OwnedFd) -> Self {
        Self(Arc::new(Inner {
            fd,
            sync_fd,
            state: Mutex::new(State::default()),
            fast_map: RwLock::new(FastMap::default()),
            running: AtomicBool::new(false),
            has_pending_generations: AtomicBool::new(false),
            has_cpu_source_receipts: AtomicBool::new(false),
            bounds_seq: AtomicU64::new(0),
            min_page: AtomicU64::new(u64::MAX),
            max_page_end: AtomicU64::new(0),
            page_buckets: [const { AtomicU64::new(0) }; 4],
        }))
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

    /// Acquire and immediately drop `fast_map.write()` as a linearizability barrier
    /// draining any concurrent `try_fast_read` / `try_fast_write` readers.
    #[inline]
    pub(super) fn sync_fast_readers(&self) {
        drop(self.0.fast_map.write());
    }

    pub(super) fn set_fast_region(&self, region: FastRegion) {
        let mut fast = self.0.fast_map.write().unwrap_or_else(|e| e.into_inner());
        fast.set_region(region);
    }

    pub(super) fn remove_fast_region(&self, start: u64, end: u64) {
        let mut fast = self.0.fast_map.write().unwrap_or_else(|e| e.into_inner());
        fast.remove_region(start, end);
    }

    pub(super) fn clear_fast_regions(&self) {
        let mut fast = self.0.fast_map.write().unwrap_or_else(|e| e.into_inner());
        fast.regions.clear();
    }

    pub(super) fn mark_watched_range(&self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        {
            let fast = self.0.fast_map.read().unwrap_or_else(|e| e.into_inner());
            if FastMap::covers_sorted(&fast.watched, start, end) {
                return;
            }
        }
        let mut fast = self.0.fast_map.write().unwrap_or_else(|e| e.into_inner());
        fast.insert_watched(start, end);
    }

    /// Publish page ranges belonging to newly captured COW generations.
    /// Acquiring `fast_map.write()` also drains any in-flight `try_fast_write`
    /// readers, establishing the linearizability cut before capture returns.
    pub(super) fn publish_pending_generations(&self, ranges: &[(u64, u64)], reset: bool) {
        let mut fast = self.0.fast_map.write().unwrap_or_else(|e| e.into_inner());
        if reset {
            fast.pending_generations.clear();
        }
        for &(lo, hi) in ranges {
            FastMap::insert_run(&mut fast.pending_generations, lo, hi);
        }
        self.set_has_pending_generations(!fast.pending_generations.is_empty());
    }

    pub(super) fn clear_pending_generations(&self) {
        let mut fast = self.0.fast_map.write().unwrap_or_else(|e| e.into_inner());
        fast.pending_generations.clear();
        self.set_has_pending_generations(false);
    }

    #[inline]
    pub(super) fn overlaps_pending_generations_fast(&self, address: u64, size: u64) -> bool {
        if size == 0 || !self.has_pending_generations() {
            return false;
        }
        let Ok((page_start, page_end)) = span(address, size) else {
            return true;
        };
        let Ok(fast) = self.0.fast_map.read() else {
            return true;
        };
        fast.overlaps_pending_generations(page_start, page_end)
    }

    #[inline]
    pub(super) fn publish_bounds(&self, pages: &pages::GuardedPages) {
        let (min, max) = pages.bounds();
        let buckets = {
            let mut fast = self.0.fast_map.write().unwrap_or_else(|e| e.into_inner());
            pages.copy_coalesced_runs(&mut fast.guarded)
        };
        let seq = self.0.bounds_seq.load(Ordering::Relaxed);
        self.0
            .bounds_seq
            .store(seq.wrapping_add(1), Ordering::Release);
        std::sync::atomic::fence(Ordering::Release);
        self.0.min_page.store(min, Ordering::Relaxed);
        self.0.max_page_end.store(max, Ordering::Relaxed);
        for i in 0..4 {
            self.0.page_buckets[i].store(buckets[i], Ordering::Relaxed);
        }
        self.0
            .bounds_seq
            .store(seq.wrapping_add(2), Ordering::Release);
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

    /// Lock-free conservative bounding-box + 256-bit 64 KiB bucket filter.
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
        let q = range_64k_buckets(start, end);
        ((b0 & q[0]) | (b1 & q[1]) | (b2 & q[2]) | (b3 & q[3])) != 0
    }

    /// Exact overlap check without locking `AddressSpace` or `CpuGuard::state`:
    /// tries lock-free seqlock filter first, then concurrent `fast_map.read()`.
    #[inline]
    pub fn overlaps_fast(&self, address: u64, size: u64) -> bool {
        if !self.may_overlap_fast(address, size) {
            return false;
        }
        let Ok((start, end)) = span(address, size) else {
            return true;
        };
        let Ok(fast) = self.0.fast_map.read() else {
            return true;
        };
        fast.overlaps_guarded(start, end)
    }

    /// Lock-free / concurrent-RwLock direct canonical guest read bypassing `SharedSpace`.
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
        let Ok(fast) = self.0.fast_map.read() else {
            return false;
        };
        if let Ok((page_start, page_end)) = span(address, size) {
            if fast.overlaps_guarded(page_start, page_end) {
                return false;
            }
        } else {
            return false;
        }
        let Some(region) = fast.find_region(address, end) else {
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

    /// Lock-free / concurrent-RwLock direct canonical guest write bypassing `SharedSpace`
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
        let Ok(fast) = self.0.fast_map.read() else {
            return false;
        };
        if fast.overlaps_guarded(page_start, page_end)
            || fast.overlaps_pending_generations(page_start, page_end)
            || fast.overlaps_watched(page_start, page_end)
        {
            return false;
        }
        let Some(region) = fast.find_region(address, end) else {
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
