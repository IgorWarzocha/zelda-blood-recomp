//! Preserve per-page fault order without a global GPU visibility wait.
use super::{CpuGuard, CpuGuardFault, PAGE_SIZE, State};
use crate::host::guard_linux::{self, Event};
use std::{
    convert::Infallible,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};

mod progress;
mod stream;
mod visibility;
pub(super) use progress::Queue as EventQueue;
pub use progress::{CpuGuardOwner, CpuGuardProgress, CpuGuardWake};

struct Blocking(Arc<dyn Fn(CpuGuardFault) -> Result<(), String> + Send + Sync>);

impl CpuGuardOwner for Blocking {
    type Attempt = CpuGuardFault;
    type Receipt = Infallible;

    fn begin(&self, fault: CpuGuardFault) -> Result<CpuGuardFault, String> {
        Ok(fault)
    }

    fn advance(&self, fault: &mut CpuGuardFault) -> Result<CpuGuardProgress<Infallible>, String> {
        (self.0)(*fault)?;
        Ok(CpuGuardProgress::Ready)
    }

    fn earlier(&self, candidate: &Infallible, _: &Infallible) -> Result<bool, String> {
        match *candidate {}
    }

    fn wait(&self, receipt: &Infallible, _: &dyn Fn() -> bool, _: Duration) -> Result<(), String> {
        match *receipt {}
    }

    fn interrupt(&self) {}
}

/// Drop after native guest workers stop. Callback failure is fatal: blocked
/// native instructions can never resume with invented GPU visibility.
pub struct CpuGuardBroker {
    guard: CpuGuard,
    stop: Arc<AtomicBool>,
    wake: CpuGuardWake,
    dispatcher: Option<JoinHandle<()>>,
    visibility: Option<JoinHandle<()>>,
    admission: Option<JoinHandle<()>>,
    materialisation: Option<JoinHandle<()>>,
    independent_publication: Option<JoinHandle<()>>,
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
        self.start_progress(Blocking(callback))
    }

    /// Admission owns the first attempt but does not wait for its producer.
    /// The original receipt waits interruptibly outside publication work.
    pub fn start_progress<O: CpuGuardOwner>(&self, owner: O) -> io::Result<CpuGuardBroker> {
        if self.0.running.swap(true, Ordering::AcqRel) {
            return Err(io::Error::other("native CPU guard broker already running"));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let owner = Arc::new(owner);
        let interrupt = owner.clone();
        let queue = Arc::new(progress::Queue::new(move || interrupt.interrupt()));
        self.state()?.queued_faults = Arc::downgrade(&queue);
        let mut broker = CpuGuardBroker {
            guard: self.clone(),
            stop: stop.clone(),
            wake: CpuGuardWake(queue.clone()),
            dispatcher: None,
            visibility: None,
            admission: None,
            materialisation: None,
            independent_publication: None,
        };
        let (admit, receive) = mpsc::sync_channel(1);
        let admission_queue = queue.clone();
        broker.admission = Some(
            std::thread::Builder::new()
                .name("guest-page-admit".into())
                .spawn(move || {
                    owned_worker(|| visibility::materialise(admission_queue, receive));
                })?,
        );
        let (send, receive) = mpsc::sync_channel(1);
        let materialisation_queue = queue.clone();
        broker.materialisation = Some(
            std::thread::Builder::new()
                .name("guest-page-materialise".into())
                .spawn(move || {
                    owned_worker(|| visibility::materialise(materialisation_queue, receive));
                })?,
        );
        let independent = if O::INDEPENDENT_PUBLICATION {
            let (send, receive) = mpsc::sync_channel(1);
            let publication_queue = queue.clone();
            broker.independent_publication = Some(
                std::thread::Builder::new()
                    .name("guest-raw-publish".into())
                    .spawn(move || {
                        owned_worker(|| visibility::materialise(publication_queue, receive));
                    })?,
            );
            Some(send)
        } else {
            None
        };
        let guard = self.clone();
        let stopped = stop.clone();
        let visibility_queue = queue.clone();
        broker.visibility = Some(
            std::thread::Builder::new()
                .name("guest-page-visibility".into())
                .spawn(move || {
                    owned_worker(|| {
                        visibility::run(
                            guard,
                            stopped,
                            visibility_queue,
                            owner,
                            admit,
                            send,
                            independent,
                        )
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
        let mut streams = stream::Streams::default();
        while !stop.load(Ordering::Acquire) {
            prefer_sync = !prefer_sync;
            let fds = [self.fd(prefer_sync), self.fd(!prefer_sync)];
            for (index, ready) in guard_linux::poll_events(fds)?.into_iter().enumerate() {
                if !ready {
                    continue;
                }
                let mut state = self.state()?;
                let synchronous = if index == 0 {
                    prefer_sync
                } else {
                    !prefer_sync
                };
                let mut routed = false;
                for event in guard_linux::read_events(fds[index], synchronous)? {
                    if state.sync.contains(event.address) != synchronous {
                        return Err(io::Error::other("native fault from obsolete registration"));
                    }
                    let owned = state.pages.generation(event.address).is_some();
                    if let Some(event) = queue.route(event, owned)? {
                        // A queued same-page predecessor keeps its order,
                        // even if another owner already released its guard.
                        streams.finish(self, &mut state, queue, &event)?;
                    } else {
                        routed = true;
                    }
                }
                drop(state);
                if routed {
                    queue.interrupt();
                }
            }
        }
        streams.report();
        Ok(())
    }

    fn finish_event(&self, state: &mut State, event: &Event) -> io::Result<()> {
        let synchronous = event.synchronous;
        let watch = (event.write && synchronous)
            .then(|| state.sync.source_fault_start(event.address))
            .flatten();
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
        if let Some(started) = watch {
            state
                .sync
                .note_source_fault(started, event.address, event.offset, event.tid);
        }
        state.pages.remove(event.address, event.address + PAGE_SIZE);
        self.publish_bounds(&state.pages);
        Ok(())
    }
}

impl Drop for CpuGuardBroker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.wake.notify();
        // The scheduler owns both senders. Join it before the execution lanes
        // so accepted work drains before any publication owner is destroyed.
        for thread in [
            self.dispatcher.take(),
            self.visibility.take(),
            self.admission.take(),
            self.materialisation.take(),
            self.independent_publication.take(),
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
        state.sync.report_sources();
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
