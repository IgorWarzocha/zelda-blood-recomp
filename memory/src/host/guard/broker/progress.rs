//! Fault arrival and producer progress share one lost-wakeup-safe notification.
use super::CpuGuardFault;
use crate::host::guard_linux::Event;
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Duration,
};

pub(super) type Work = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// Own one publication from admission through physical readiness. A retry on
/// producer progress must lend the original attempt, not reconstruct it.
pub trait CpuGuardOwner: Send + Sync + 'static {
    type Attempt: Send;
    type Receipt: Send;

    /// Enable a separate publication lane for ready work that never needs the
    /// producer owner used by fallback admission or materialisation.
    const INDEPENDENT_PUBLICATION: bool = false;

    fn begin(&self, fault: CpuGuardFault) -> Result<Self::Attempt, String>;
    fn advance(
        &self,
        attempt: &mut Self::Attempt,
    ) -> Result<CpuGuardProgress<Self::Receipt>, String>;

    /// Select the first physical dependency to wait on. Other attempted
    /// publications stay owned; a newly queued head can interrupt the wait.
    fn earlier(&self, candidate: &Self::Receipt, current: &Self::Receipt) -> Result<bool, String>;
    fn wait(
        &self,
        receipt: &Self::Receipt,
        changed: &dyn Fn() -> bool,
        timeout: Duration,
    ) -> Result<(), String>;
    fn interrupt(&self);
}

pub enum CpuGuardProgress<R> {
    /// Whole-page publication and its original fault verdict are available.
    Ready,
    /// The original physical receipt still has to complete.
    Waiting(R),
    /// Commit did not establish the original fault page. Requalify it, but
    /// don't extend that retry to optional neighbouring observations.
    Retry,
    /// Run an admission that may need a contended producer owner. On
    /// notification, resume the same attempt and lend its admitted receipt.
    Admit(Box<dyn FnOnce() -> Result<(), String> + Send>),
    /// Materialise only after physical readiness. Accepted work runs once
    /// during shutdown too; after the commit, recheck the original page.
    Work(Box<dyn FnOnce() -> Result<(), String> + Send>),
    /// Same completion contract as Work, but must not acquire the producer
    /// owner, submit work, or wait on a physical receipt.
    PublishIndependent(Box<dyn FnOnce() -> Result<(), String> + Send>),
}

/// A producer notification is a reason to recheck, never a visibility proof.
#[derive(Clone)]
pub struct CpuGuardWake(pub(super) Arc<Queue>);

impl CpuGuardWake {
    pub fn notify(&self) {
        let mut state = self
            .0
            .state
            .lock()
            .expect("native visibility queue poisoned");
        self.0.notify(&mut state);
        drop(state);
        self.0.interrupt();
    }
}

#[derive(Default)]
struct State {
    generation: u64,
    events: Vec<Event>,
    completed: Vec<u64>,
    // Includes events already taken by the scheduler. An unowned later fault
    // must not bypass an earlier same-page materialisation or WP/COW event.
    pending: BTreeMap<u64, usize>,
}

pub(in crate::host::guard) struct Queue {
    state: Mutex<State>,
    ready: Condvar,
    interrupt: Box<dyn Fn() + Send + Sync>,
}

impl Queue {
    pub(super) fn new(interrupt: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            state: Mutex::default(),
            ready: Condvar::new(),
            interrupt: Box::new(interrupt),
        }
    }

    pub(super) fn interrupt(&self) {
        // Vulkan's interrupt lock may enclose changed(). No caller holds
        // the queue or the guard registry while invoking this callback.
        (self.interrupt)();
    }

    pub(super) fn changed(&self, observed: u64) -> bool {
        self.state()
            .map_or(true, |state| state.generation != observed)
    }

    fn state(&self) -> io::Result<MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| io::Error::other("native visibility queue poisoned"))
    }

    fn notify(&self, state: &mut State) {
        state.generation = state.generation.wrapping_add(1);
        self.ready.notify_all();
    }

    /// Return an unowned event only if no earlier event for its page remains.
    pub(super) fn route(&self, event: Event, owned: bool) -> io::Result<Option<Event>> {
        let mut state = self.state()?;
        if !owned && !state.pending.contains_key(&event.address) {
            return Ok(Some(event));
        }
        let count = state.pending.entry(event.address).or_default();
        *count = count
            .checked_add(1)
            .ok_or_else(|| io::Error::other("native visibility event count exhausted"))?;
        state.events.push(event);
        self.notify(&mut state);
        Ok(None)
    }

    pub(super) fn take(&self) -> io::Result<(u64, Vec<Event>, Vec<u64>)> {
        let mut state = self.state()?;
        Ok((
            state.generation,
            std::mem::take(&mut state.events),
            std::mem::take(&mut state.completed),
        ))
    }

    pub(in crate::host::guard) fn unqueued_end(&self, start: u64, end: u64) -> io::Result<u64> {
        Ok(self
            .state()?
            .pending
            .range(start..end)
            .next()
            .map_or(end, |(&addr, _)| addr))
    }

    pub(super) fn finish(&self, address: u64) -> io::Result<()> {
        let mut state = self.state()?;
        let count = state
            .pending
            .get_mut(&address)
            .ok_or_else(|| io::Error::other("native visibility event lost its owner"))?;
        *count -= 1;
        if *count == 0 {
            state.pending.remove(&address);
        }
        Ok(())
    }

    pub(super) fn complete(&self, address: u64) -> io::Result<()> {
        let mut state = self.state()?;
        state.completed.push(address);
        self.notify(&mut state);
        drop(state);
        self.interrupt();
        Ok(())
    }

    pub(super) fn wait(&self, observed: u64, timeout: Option<Duration>) -> io::Result<()> {
        let state = self.state()?;
        if let Some(timeout) = timeout {
            let _guard = self
                .ready
                .wait_timeout_while(state, timeout, |state| state.generation == observed)
                .map_err(|_| io::Error::other("native visibility queue poisoned"))?;
        } else {
            let _guard = self
                .ready
                .wait_while(state, |state| state.generation == observed)
                .map_err(|_| io::Error::other("native visibility queue poisoned"))?;
        }
        Ok(())
    }
}
