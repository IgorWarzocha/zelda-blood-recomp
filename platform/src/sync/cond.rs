//! A sequence number. A waiter reads it before releasing the mutex, so a
//! signal between the release and the sleep is not lost.

use std::sync::atomic::{AtomicU32, Ordering};

use super::{Mutex, futex};
use crate::{Result, os};

/// Sequence number in the first 32 bits.
#[derive(Debug)]
pub struct Cond {
    seq: AtomicU32,
}

impl Default for Cond {
    fn default() -> Self {
        Self::new()
    }
}

impl Cond {
    pub const fn new() -> Self {
        Self {
            seq: AtomicU32::new(0),
        }
    }

    /// `mutex` is held exclusively.
    pub fn wait(&self, mutex: &Mutex) -> Result<()> {
        let seq = self.seq.load(Ordering::Relaxed);
        mutex.unlock()?;
        futex::wait(self.seq.as_ptr(), seq, std::ptr::null());
        mutex.lock()
    }

    /// `false` on timeout. A spurious wakeup reports `true`.
    pub fn wait_timeout(&self, mutex: &Mutex, timeout_ns: u64) -> Result<bool> {
        let seq = self.seq.load(Ordering::Relaxed);
        let limit = os::timespec_from_ns(timeout_ns);
        mutex.unlock()?;
        let woke = futex::wait(self.seq.as_ptr(), seq, &limit);
        let timed_out = woke == -1 && os::errno() == libc::ETIMEDOUT;
        mutex.lock()?;
        Ok(!timed_out)
    }

    pub fn wait_timeout_ms(&self, mutex: &Mutex, timeout_ms: u32) -> Result<bool> {
        self.wait_timeout(mutex, u64::from(timeout_ms) * 1_000_000)
    }

    pub fn signal(&self) -> Result<()> {
        self.seq.fetch_add(1, Ordering::Release);
        futex::wake(self.seq.as_ptr(), 1);
        Ok(())
    }

    pub fn broadcast(&self) -> Result<()> {
        self.seq.fetch_add(1, Ordering::Release);
        futex::wake(self.seq.as_ptr(), libc::c_int::MAX as u32);
        Ok(())
    }
}
