//! Fault arrival and producer progress share one lost-wakeup-safe notification.
use crate::host::guard_linux::Event;
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Duration,
};

pub(super) type Work = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// One nonblocking admission attempt for the original page generation.
pub enum CpuGuardProgress {
    /// Whole-page publication and its original fault verdict are available.
    Ready,
    /// Its producer has not progressed. Notify the broker when it can retry.
    Pending,
    /// Owned materialisation, including publication/commit and its fault verdict.
    /// Accepted work runs once on the broker's single execution lane, even if
    /// shutdown starts. Completion causes another admission attempt, not a wake
    /// of the guest instruction by itself.
    Work(Box<dyn FnOnce() -> Result<(), String> + Send>),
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

#[derive(Default)]
pub(super) struct Queue {
    state: Mutex<State>,
    ready: Condvar,
}

impl Queue {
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

    pub(super) fn unqueued_end(&self, start: u64, end: u64) -> io::Result<u64> {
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
