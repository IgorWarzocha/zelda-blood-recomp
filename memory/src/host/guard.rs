//! Native instructions wait in the kernel until their canonical page is ready.
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

struct Inner {
    fd: OwnedFd,
    sync_fd: OwnedFd,
    state: Mutex<State>,
    running: AtomicBool,
    bounds_seq: AtomicU64,
    min_page: AtomicU64,
    max_page_end: AtomicU64,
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
            running: AtomicBool::new(false),
            bounds_seq: AtomicU64::new(0),
            min_page: AtomicU64::new(u64::MAX),
            max_page_end: AtomicU64::new(0),
        }))
    }

    #[inline]
    fn publish_bounds(&self, pages: &pages::GuardedPages) {
        let (min, max) = pages.bounds();
        let seq = self.0.bounds_seq.load(Ordering::Relaxed);
        self.0
            .bounds_seq
            .store(seq.wrapping_add(1), Ordering::Release);
        std::sync::atomic::fence(Ordering::Release);
        self.0.min_page.store(min, Ordering::Relaxed);
        self.0.max_page_end.store(max, Ordering::Relaxed);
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

    /// Lock-free conservative bounding-box check. Returns `false` only when
    /// `[address, address + size)` is proven disjoint from all guarded pages.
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
        std::sync::atomic::fence(Ordering::Acquire);
        let seq2 = self.0.bounds_seq.load(Ordering::Relaxed);
        if seq1 != seq2 {
            return true;
        }
        min < max && start < max && end > min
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
