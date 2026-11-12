//! Native instructions wait in the kernel until their canonical page is ready.
use std::collections::BTreeMap;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::{MADV_DONTNEED, PAGE_SIZE, madvise};

#[derive(Clone, Copy, Debug)]
pub struct CpuGuardFault {
    pub address: u64,
    pub generation: u64,
    pub write: bool,
}

struct View {
    start: u64,
    end: u64,
    canonical: u64,
}

#[derive(Default)]
struct State {
    generation: u64,
    pages: BTreeMap<u64, u64>,
    views: Vec<View>,
}

struct Inner {
    fd: OwnedFd,
    state: Mutex<State>,
    running: AtomicBool,
}

/// Shared control for the address space's one synchronous native-fault broker.
#[derive(Clone)]
pub struct CpuGuard(Arc<Inner>);

/// Drop only after all native guest workers have stopped. A callback failure is
/// fatal: resuming a native instruction with stale GPU-owned bytes is forbidden.
pub struct CpuGuardBroker {
    guard: CpuGuard,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl CpuGuard {
    pub(super) fn new(fd: OwnedFd) -> Self {
        Self(Arc::new(Inner {
            fd,
            state: Mutex::new(State::default()),
            running: AtomicBool::new(false),
        }))
    }

    fn state(&self) -> io::Result<std::sync::MutexGuard<'_, State>> {
        self.0
            .state
            .lock()
            .map_err(|_| io::Error::other("native CPU guard poisoned"))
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
            state.pages.retain(|&page, _| page < start || page >= end);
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
        let newly_revoked: Vec<_> = (start..end)
            .step_by(PAGE_SIZE as usize)
            .filter(|page| !state.pages.contains_key(page))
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
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            state.pages.insert(page, generation);
        }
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
        }
        Ok((generation, newly_revoked))
    }

    /// Release only the still-current ownership generation. Newer producers
    /// retain their guard. Publication must finish before this method is called.
    pub fn release(&self, address: u64, size: u64, generation: u64) -> io::Result<bool> {
        let (start, end) = span(address, size)?;
        let mut state = self.state()?;
        let mut complete = true;
        for page in (start..end).step_by(PAGE_SIZE as usize) {
            match state.pages.get(&page).copied() {
                Some(current) if current == generation => {
                    super::guard_linux::resume(self.0.fd.as_raw_fd(), page)?;
                    state.pages.remove(&page);
                }
                Some(_) => complete = false,
                None => {}
            }
        }
        Ok(complete)
    }

    pub fn overlaps(&self, address: u64, size: u64) -> bool {
        if size == 0 {
            return false;
        }
        let Ok((start, end)) = span(address, size) else {
            return true;
        };
        self.state()
            .map_or(true, |state| state.pages.range(start..end).next().is_some())
    }

    pub fn is_active(&self) -> bool {
        self.0.running.load(Ordering::Acquire)
    }

    pub fn generation(&self, address: u64) -> Option<u64> {
        self.state()
            .expect("native CPU guard registry poisoned")
            .pages
            .get(&(address & !(PAGE_SIZE - 1)))
            .copied()
    }

    pub(crate) fn prepare_cpu_read(&self, address: u64, size: u64) -> io::Result<()> {
        let (start, end) = span(address, size)?;
        let state = self.state()?;
        if state.pages.range(start..end).next().is_some() {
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
                super::guard_linux::resume(self.0.fd.as_raw_fd(), page)?;
            }
        }
        Ok(())
    }

    pub fn start(
        &self,
        callback: Arc<dyn Fn(CpuGuardFault) -> Result<(), String> + Send + Sync>,
    ) -> io::Result<CpuGuardBroker> {
        if self.0.running.swap(true, Ordering::AcqRel) {
            return Err(io::Error::other("native CPU guard broker already running"));
        }
        let guard = self.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let result = std::thread::Builder::new().name("guest-page-visibility".into()).spawn(move || {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| guard.serve(&stopped, &*callback))) {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    eprintln!("memory: native CPU visibility broker failed: {error}");
                    std::process::abort();
                }
                Err(_) => {
                    eprintln!("memory: native CPU visibility broker panicked with native instructions potentially blocked");
                    std::process::abort();
                }
            }
        });
        match result {
            Ok(thread) => Ok(CpuGuardBroker {
                guard: self.clone(),
                stop,
                thread: Some(thread),
            }),
            Err(error) => {
                self.0.running.store(false, Ordering::Release);
                Err(error)
            }
        }
    }

    fn serve(
        &self,
        stop: &AtomicBool,
        callback: &(dyn Fn(CpuGuardFault) -> Result<(), String> + Send + Sync),
    ) -> io::Result<()> {
        while !stop.load(Ordering::Acquire) {
            let Some((address, write)) = super::guard_linux::event(self.0.fd.as_raw_fd())? else {
                continue;
            };
            loop {
                let generation = self.state()?.pages.get(&address).copied();
                if let Some(generation) = generation {
                    // Never retain the registry lock across renderer/space locks.
                    callback(CpuGuardFault {
                        address,
                        generation,
                        write,
                    })
                    .map_err(io::Error::other)?;
                }
                let mut state = self.state()?;
                if state.pages.get(&address).copied() != generation {
                    continue;
                }
                super::guard_linux::resume(self.0.fd.as_raw_fd(), address)?;
                state.pages.remove(&address);
                break;
            }
        }
        Ok(())
    }
}

impl Drop for CpuGuardBroker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                eprintln!("memory: native CPU visibility broker panicked");
                std::process::abort();
            }
        }
        self.guard.0.running.store(false, Ordering::Release);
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
