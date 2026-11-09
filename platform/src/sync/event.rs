//! Manual and auto-reset events from `common.c`, built on the futex lock.

use std::sync::atomic::{AtomicU32, Ordering};

use super::{Cond, Mutex};
use crate::{Result, time};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventReset {
    /// Lets one waiter through and clears itself.
    Auto,
    /// Stays set until [`Event::reset`].
    Manual,
}

pub struct Event {
    reset: EventReset,
    mutex: Mutex,
    cond: Cond,
    set: AtomicU32,
}

impl Event {
    pub const fn new(reset: EventReset, initially_set: bool) -> Self {
        Self {
            reset,
            mutex: Mutex::new(),
            cond: Cond::new(),
            set: AtomicU32::new(initially_set as u32),
        }
    }

    pub const fn reset_mode(&self) -> EventReset {
        self.reset
    }

    pub fn is_set(&self) -> bool {
        if self.mutex.lock().is_err() {
            return false;
        }
        let set = self.flag();
        let _ = self.mutex.unlock();
        set
    }

    pub fn set(&self) -> Result<()> {
        self.mutex.lock()?;
        self.set.store(1, Ordering::Relaxed);
        if self.reset == EventReset::Manual {
            self.cond.broadcast()?;
        } else {
            self.cond.signal()?;
        }
        self.mutex.unlock()
    }

    pub fn reset(&self) -> Result<()> {
        self.mutex.lock()?;
        self.set.store(0, Ordering::Relaxed);
        self.mutex.unlock()
    }

    pub fn wait(&self) -> Result<()> {
        self.mutex.lock()?;
        while !self.flag() {
            self.cond.wait(&self.mutex)?;
        }
        self.consume_auto();
        self.mutex.unlock()
    }

    /// `true` when the event was set, `false` on timeout.
    pub fn wait_timeout(&self, timeout_ns: u64) -> Result<bool> {
        let end = time::now_ns()?.wrapping_add(timeout_ns);
        self.mutex.lock()?;
        while !self.flag() {
            let now = time::now_ns()?;
            if now >= end {
                break;
            }
            self.cond.wait_timeout(&self.mutex, end - now)?;
        }
        let got = self.flag();
        if got {
            self.consume_auto();
        }
        self.mutex.unlock()?;
        Ok(got)
    }

    fn flag(&self) -> bool {
        self.set.load(Ordering::Relaxed) != 0
    }

    fn consume_auto(&self) {
        if self.reset == EventReset::Auto {
            self.set.store(0, Ordering::Relaxed);
        }
    }
}
