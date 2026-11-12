//! Bound simultaneous external IR heaps, independently of source worker count.
use super::CompileFailure;
use std::sync::{Condvar, Mutex};

pub(super) const ACTIVE: usize = 8;
static RUNNING: Mutex<usize> = Mutex::new(0);
static AVAILABLE: Condvar = Condvar::new();

pub(super) fn active() -> usize {
    *RUNNING.lock().expect("optimizer scheduling lock poisoned")
}

pub(super) struct Slot;

impl Slot {
    pub(super) fn acquire() -> Result<Self, CompileFailure> {
        let failed = |_| CompileFailure::Optimizer("optimizer scheduling lock poisoned".into());
        let mut running = RUNNING.lock().map_err(failed)?;
        while *running >= ACTIVE {
            running = AVAILABLE.wait(running).map_err(failed)?;
        }
        *running += 1;
        Ok(Self)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut running = RUNNING.lock().expect("optimizer scheduling lock poisoned");
        *running = running.checked_sub(1).expect("optimizer slot ownership");
        AVAILABLE.notify_one();
    }
}
