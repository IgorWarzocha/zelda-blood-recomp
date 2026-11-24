//! Bound simultaneous external IR heaps, independently of source worker count.
use super::CompileFailure;
use std::sync::{Condvar, Mutex, PoisonError};

pub(super) const ACTIVE: usize = 8;
static RUNNING: Mutex<usize> = Mutex::new(0);
static AVAILABLE: Condvar = Condvar::new();

pub(super) fn active() -> usize {
    *RUNNING.lock().expect("optimizer scheduling lock poisoned")
}

pub(super) fn wake_waiters() {
    // Serialize notification with the final check before a waiter releases
    // RUNNING.
    let _running = RUNNING.lock().unwrap_or_else(|error| error.into_inner());
    AVAILABLE.notify_all();
}

fn poisoned<T>(_: PoisonError<T>) -> CompileFailure {
    CompileFailure::Optimizer("optimizer scheduling lock poisoned".into())
}

pub(super) struct Slot;

impl Slot {
    pub(super) fn acquire() -> Result<Self, CompileFailure> {
        let mut running = RUNNING.lock().map_err(poisoned)?;
        loop {
            super::check_cancel()?;
            if *running < ACTIVE {
                *running += 1;
                return Ok(Self);
            }
            running = AVAILABLE.wait(running).map_err(poisoned)?;
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut running = RUNNING.lock().expect("optimizer scheduling lock poisoned");
        *running = running.checked_sub(1).expect("optimizer slot ownership");
        AVAILABLE.notify_one();
    }
}
