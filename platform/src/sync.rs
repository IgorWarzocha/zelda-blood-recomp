//! Locks, condition variables, and the helpers built on them.
//!
//! [`Mutex`] and [`Cond`] are the Linux futex objects. [`RMutex`], [`Once`],
//! and [`Event`] are built on those locks and are shared by every host.
//! A mutex is a reader-writer lock taken exclusively or shared, and it is not
//! recursive. Zero-initialized C storage is an unlocked mutex or an empty
//! condition variable; [`Default`] is that state, with no kernel object yet.

use crate::{pending, Result};

/// Exclusive or shared lock. Not recursive.
#[derive(Debug, Default)]
pub struct Mutex {
    _private: (),
}

impl Mutex {
    pub const fn new() -> Self {
        Self { _private: () }
    }

    pub fn lock(&self) -> Result<()> {
        pending()
    }

    /// `true` when the exclusive lock was acquired.
    pub fn try_lock(&self) -> Result<bool> {
        pending()
    }

    pub fn unlock(&self) -> Result<()> {
        pending()
    }

    pub fn lock_shared(&self) -> Result<()> {
        pending()
    }

    pub fn try_lock_shared(&self) -> Result<bool> {
        pending()
    }

    pub fn unlock_shared(&self) -> Result<()> {
        pending()
    }
}

#[derive(Debug, Default)]
pub struct Cond {
    _private: (),
}

impl Cond {
    pub const fn new() -> Self {
        Self { _private: () }
    }

    /// `mutex` is held exclusively.
    pub fn wait(&self, _mutex: &Mutex) -> Result<()> {
        pending()
    }

    /// `false` on timeout. A spurious wakeup reports `true`.
    pub fn wait_timeout(&self, _mutex: &Mutex, _timeout_ns: u64) -> Result<bool> {
        pending()
    }

    pub fn wait_timeout_ms(&self, mutex: &Mutex, timeout_ms: u32) -> Result<bool> {
        self.wait_timeout(mutex, u64::from(timeout_ms) * 1_000_000)
    }

    pub fn signal(&self) -> Result<()> {
        pending()
    }

    pub fn broadcast(&self) -> Result<()> {
        pending()
    }
}

/// Mutex the holding thread may take again, unlocked once per lock.
#[derive(Debug, Default)]
pub struct RMutex {
    _private: (),
}

impl RMutex {
    pub const fn new() -> Self {
        Self { _private: () }
    }

    pub fn lock(&self) -> Result<()> {
        pending()
    }

    pub fn unlock(&self) -> Result<()> {
        pending()
    }
}

/// One-time initialisation. The first caller runs the function; the others
/// wait until it returns.
#[derive(Debug, Default)]
pub struct Once {
    _private: (),
}

impl Once {
    pub const fn new() -> Self {
        Self { _private: () }
    }

    pub fn call<F>(&self, _init: F) -> Result<()>
    where
        F: FnOnce(),
    {
        pending()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventReset {
    /// Lets one waiter through and clears itself.
    Auto,
    /// Stays set until [`Event::reset`].
    Manual,
}

pub struct Event {
    reset: EventReset,
    set: bool,
}

impl Event {
    pub const fn new(reset: EventReset, initially_set: bool) -> Self {
        Self {
            reset,
            set: initially_set,
        }
    }

    pub const fn reset_mode(&self) -> EventReset {
        self.reset
    }

    pub const fn is_set(&self) -> bool {
        self.set
    }

    pub fn set(&self) -> Result<()> {
        pending()
    }

    pub fn reset(&self) -> Result<()> {
        pending()
    }

    pub fn wait(&self) -> Result<()> {
        pending()
    }

    /// `true` when the event was set, `false` on timeout.
    pub fn wait_timeout(&self, _timeout_ns: u64) -> Result<bool> {
        pending()
    }
}
