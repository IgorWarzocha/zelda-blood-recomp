//! Keep pre-write retention flowing while a GPU visibility consumer waits.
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
    time::Duration,
};

/// Drop after native guest workers stop. Callback failure is fatal: blocked
/// native instructions can never resume with invented GPU visibility.
pub struct CpuGuardBroker {
    guard: CpuGuard,
    stop: Arc<AtomicBool>,
    dispatcher: Option<JoinHandle<()>>,
    visibility: Option<JoinHandle<()>>,
}

impl CpuGuard {
    pub fn start(
        &self,
        callback: Arc<dyn Fn(CpuGuardFault) -> Result<(), String> + Send + Sync>,
    ) -> io::Result<CpuGuardBroker> {
        if self.0.running.swap(true, Ordering::AcqRel) {
            return Err(io::Error::other("native CPU guard broker already running"));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (send, receive) = mpsc::channel();
        let guard = self.clone();
        let stopped = stop.clone();
        let visibility = match std::thread::Builder::new()
            .name("guest-page-visibility".into())
            .spawn(move || {
                owned_worker(|| {
                    while !stopped.load(Ordering::Acquire) {
                        match receive.recv_timeout(Duration::from_millis(50)) {
                            Ok(event) => guard.service_visibility(event, &*callback)?,
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    Ok(())
                });
            }) {
            Ok(thread) => thread,
            Err(error) => {
                self.0.running.store(false, Ordering::Release);
                return Err(error);
            }
        };
        let guard = self.clone();
        let stopped = stop.clone();
        match std::thread::Builder::new()
            .name("guest-page-dispatch".into())
            .spawn(move || {
                owned_worker(|| guard.dispatch(&stopped, send));
            }) {
            Ok(dispatcher) => Ok(CpuGuardBroker {
                guard: self.clone(),
                stop,
                dispatcher: Some(dispatcher),
                visibility: Some(visibility),
            }),
            Err(error) => {
                stop.store(true, Ordering::Release);
                if visibility.join().is_err() {
                    std::process::abort();
                }
                self.0.running.store(false, Ordering::Release);
                Err(error)
            }
        }
    }

    fn dispatch(&self, stop: &AtomicBool, send: mpsc::Sender<Event>) -> io::Result<()> {
        let mut prefer_sync = false;
        while !stop.load(Ordering::Acquire) {
            prefer_sync = !prefer_sync;
            let fds = [self.fd(prefer_sync), self.fd(!prefer_sync)];
            for event in guard_linux::events(fds)? {
                let mut state = self.state()?;
                if state.pages.contains_key(&event.address) {
                    // An owned GPU page can wait on replay or guest semaphore
                    // producers. Never strand unrelated WP faults behind this
                    // callback on the one fd dispatcher.
                    drop(state);
                    send.send(event)
                        .map_err(|_| io::Error::other("native visibility worker stopped"))?;
                } else {
                    self.finish_event(&mut state, event)?;
                }
            }
        }
        Ok(())
    }

    fn service_visibility(
        &self,
        event: Event,
        callback: &(dyn Fn(CpuGuardFault) -> Result<(), String> + Send + Sync),
    ) -> io::Result<()> {
        loop {
            let generation = self.state()?.pages.get(&event.address).copied();
            if let Some(generation) = generation {
                callback(CpuGuardFault {
                    address: event.address,
                    generation,
                    write: event.write,
                })
                .map_err(io::Error::other)?;
            }
            let mut state = self.state()?;
            if state.pages.get(&event.address).copied() != generation {
                continue;
            }
            return self.finish_event(&mut state, event);
        }
    }

    fn finish_event(&self, state: &mut State, event: Event) -> io::Result<()> {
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
        state.pages.remove(&event.address);
        Ok(())
    }
}

impl Drop for CpuGuardBroker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for thread in [self.dispatcher.take(), self.visibility.take()]
            .into_iter()
            .flatten()
        {
            if thread.join().is_err() {
                eprintln!("memory: native CPU fault broker panicked");
                std::process::abort();
            }
        }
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
