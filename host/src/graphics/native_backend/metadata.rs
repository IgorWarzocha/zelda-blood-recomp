//! Owned metadata leases survive accepted queue work without a thread-bound guard.
use super::fault;
use crate::fault::BootFault;
use std::sync::{Arc, Condvar, Mutex};

#[derive(Default)]
struct State {
    readers: usize,
    writing: bool,
    waiting_writers: usize,
}

#[derive(Default)]
pub(super) struct Metadata {
    state: Mutex<State>,
    changed: Condvar,
}

pub(super) struct Read(Arc<Metadata>);
pub(super) struct Write(Arc<Metadata>);

impl Metadata {
    pub(super) fn try_read(self: &Arc<Self>) -> Result<Option<Read>, BootFault> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| fault("NVN metadata owner poisoned"))?;
        if state.writing || state.waiting_writers != 0 {
            return Ok(None);
        }
        state.readers = state
            .readers
            .checked_add(1)
            .ok_or_else(|| fault("NVN metadata reader count exhausted"))?;
        Ok(Some(Read(self.clone())))
    }

    pub(super) fn read(self: &Arc<Self>) -> Result<Read, BootFault> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| fault("NVN metadata owner poisoned"))?;
        while state.writing || state.waiting_writers != 0 {
            state = self
                .changed
                .wait(state)
                .map_err(|_| fault("NVN metadata wait poisoned"))?;
        }
        state.readers = state
            .readers
            .checked_add(1)
            .ok_or_else(|| fault("NVN metadata reader count exhausted"))?;
        Ok(Read(self.clone()))
    }

    pub(super) fn try_write(self: &Arc<Self>) -> Result<Option<Write>, BootFault> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| fault("NVN metadata owner poisoned"))?;
        if state.writing || state.readers != 0 || state.waiting_writers != 0 {
            return Ok(None);
        }
        state.writing = true;
        Ok(Some(Write(self.clone())))
    }

    pub(super) fn write(self: &Arc<Self>) -> Result<Write, BootFault> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| fault("NVN metadata owner poisoned"))?;
        state.waiting_writers += 1;
        while state.writing || state.readers != 0 {
            state = self
                .changed
                .wait(state)
                .map_err(|_| fault("NVN metadata wait poisoned"))?;
        }
        state.waiting_writers -= 1;
        state.writing = true;
        Ok(Write(self.clone()))
    }
}

impl Drop for Read {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.readers -= 1;
        if state.readers == 0 {
            self.0.changed.notify_all();
        }
    }
}

impl Drop for Write {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.writing = false;
        self.0.changed.notify_all();
    }
}
