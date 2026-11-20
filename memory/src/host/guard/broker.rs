//! Preserve per-page fault order without a global GPU visibility wait.
use super::{CpuGuard, CpuGuardFault, PAGE_SIZE, State};
use crate::host::guard_linux::{self, Event};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
};

mod progress;
mod visibility;
pub use progress::{CpuGuardProgress, CpuGuardWake};

/// Drop after native guest workers stop. Callback failure is fatal: blocked
/// native instructions can never resume with invented GPU visibility.
pub struct CpuGuardBroker {
    guard: CpuGuard,
    stop: Arc<AtomicBool>,
    wake: CpuGuardWake,
    dispatcher: Option<JoinHandle<()>>,
    visibility: Option<JoinHandle<()>>,
    materialisation: Option<JoinHandle<()>>,
}

impl CpuGuardBroker {
    /// Subscribe to producer progress, then notify once to close the gap
    /// between starting the broker and installing the subscription.
    pub fn wake(&self) -> CpuGuardWake {
        self.wake.clone()
    }
}

impl CpuGuard {
    /// Blocking callback entry point. Use `start_progress` to let independent
    /// pages advance while a producer or owned materialisation is pending.
    pub fn start(
        &self,
        callback: Arc<dyn Fn(CpuGuardFault) -> Result<(), String> + Send + Sync>,
    ) -> io::Result<CpuGuardBroker> {
        self.start_progress(Arc::new(move |fault| {
            callback(fault).map(|()| CpuGuardProgress::Ready)
        }))
    }

    /// Admission must not wait for a producer. Return Pending with a progress
    /// notification, or transfer owned blocking work to the execution lane.
    /// No broker/history lock is retained across either callback or work body.
    pub fn start_progress(
        &self,
        callback: Arc<dyn Fn(CpuGuardFault) -> Result<CpuGuardProgress, String> + Send + Sync>,
    ) -> io::Result<CpuGuardBroker> {
        if self.0.running.swap(true, Ordering::AcqRel) {
            return Err(io::Error::other("native CPU guard broker already running"));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(progress::Queue::default());
        let mut broker = CpuGuardBroker {
            guard: self.clone(),
            stop: stop.clone(),
            wake: CpuGuardWake(queue.clone()),
            dispatcher: None,
            visibility: None,
            materialisation: None,
        };
        let (send, receive) = mpsc::channel();
        let materialisation_queue = queue.clone();
        broker.materialisation = Some(
            std::thread::Builder::new()
                .name("guest-page-materialise".into())
                .spawn(move || {
                    owned_worker(|| visibility::materialise(materialisation_queue, receive));
                })?,
        );
        let guard = self.clone();
        let stopped = stop.clone();
        let visibility_queue = queue.clone();
        broker.visibility = Some(
            std::thread::Builder::new()
                .name("guest-page-visibility".into())
                .spawn(move || {
                    owned_worker(|| {
                        visibility::run(guard, stopped, visibility_queue, callback, send)
                    });
                })?,
        );
        let guard = self.clone();
        broker.dispatcher = Some(
            std::thread::Builder::new()
                .name("guest-page-dispatch".into())
                .spawn(move || owned_worker(|| guard.dispatch(&stop, &queue)))?,
        );
        Ok(broker)
    }

    fn dispatch(&self, stop: &AtomicBool, queue: &progress::Queue) -> io::Result<()> {
        let mut prefer_sync = false;
        let mut successor = None;
        let mut mapped_ahead = 0u64;
        while !stop.load(Ordering::Acquire) {
            prefer_sync = !prefer_sync;
            let fds = [self.fd(prefer_sync), self.fd(!prefer_sync)];
            for event in guard_linux::events(fds)? {
                let mut state = self.state()?;
                let owned = state.pages.generation(event.address).is_some();
                if let Some(event) = queue.route(event, owned)? {
                    // Unrelated WP/COW remains independent of GPU admission.
                    // A queued same-page predecessor always keeps event order,
                    // even if another owner has already released its guard.
                    let mut installed = None;
                    if !event.write_protect && !(event.write && state.sync.contains(event.address))
                    {
                        if successor == Some((event.tid, event.address)) {
                            installed = self.stream_minor(&state, queue, event.address)?;
                        }
                        successor =
                            Some((event.tid, event.address + installed.unwrap_or(PAGE_SIZE)));
                    } else {
                        successor = None;
                    }
                    if let Some(extent) = installed {
                        mapped_ahead += extent / PAGE_SIZE - 1;
                    } else {
                        self.finish_event(&mut state, &event)?;
                    }
                }
            }
        }
        if mapped_ahead != 0 {
            eprintln!(
                "memory: sequential minor faults installed {mapped_ahead} additional protected PTEs"
            );
        }
        Ok(())
    }

    fn stream_minor(
        &self,
        state: &State,
        queue: &progress::Queue,
        start: u64,
    ) -> io::Result<Option<u64>> {
        let Some(view) = state
            .views
            .iter()
            .find(|v| v.start <= start && start < v.end)
        else {
            return Ok(None);
        };
        let limit = (start + 64 * PAGE_SIZE).min(view.end);
        let (_, end, synchronous) = state.sync.spans(start, limit)[0];
        let end = state
            .pages
            .intersections(start, end)
            .next()
            .map_or(end, |(lo, _)| lo);
        let end = queue.unqueued_end(start, end)?;
        if end <= start + PAGE_SIZE {
            return Ok(None);
        }
        guard_linux::resume_run(self.fd(synchronous), start, end - start).map(Some)
    }

    fn finish_event(&self, state: &mut State, event: &Event) -> io::Result<()> {
        let synchronous = state.sync.contains(event.address);
        if event.write_protect {
            if !synchronous {
                return Err(io::Error::other(
                    "native WP event outside synchronous mapping",
                ));
            }
            state
                .sync
                .before_write(self.fd(true), event.address, PAGE_SIZE)?;
        } else if event.write && synchronous {
            state.sync.note_pending_write(event.address, PAGE_SIZE)?;
            guard_linux::resume_write(self.fd(true), event.address)?;
        } else {
            guard_linux::resume(self.fd(synchronous), event.address)?;
        }
        state.pages.remove(event.address, event.address + PAGE_SIZE);
        Ok(())
    }
}

impl Drop for CpuGuardBroker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.wake.notify();
        // The scheduler owns the execution sender. Join it before the execution
        // lane so accepted work drains before that lane is destroyed.
        for thread in [
            self.dispatcher.take(),
            self.visibility.take(),
            self.materialisation.take(),
        ]
        .into_iter()
        .flatten()
        {
            if thread.join().is_err() {
                eprintln!("memory: native CPU fault broker panicked");
                std::process::abort();
            }
        }
        let mut state = self
            .guard
            .state()
            .expect("native CPU guard history available after broker shutdown");
        state.sync.clear_source_receipts();
        self.guard.0.running.store(false, Ordering::Release);
    }
}

fn owned_worker(body: impl FnOnce() -> io::Result<()>) {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            eprintln!("memory: native CPU fault broker failed: {error}");
            std::process::abort();
        }
        Err(_) => {
            eprintln!(
                "memory: native CPU fault broker panicked with native instructions potentially blocked"
            );
            std::process::abort();
        }
    }
}
