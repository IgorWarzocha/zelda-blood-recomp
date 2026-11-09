//! One-time initialisation from `common.c`. State 0 has not run, 1 is running,
//! and 2 is done. Waiters sleep on one process-wide condition variable.

use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

use super::{Cond, Mutex};
use crate::Result;

#[derive(Debug)]
pub struct Once {
    state: AtomicI32,
}

impl Default for Once {
    fn default() -> Self {
        Self::new()
    }
}

impl Once {
    pub const fn new() -> Self {
        Self {
            state: AtomicI32::new(0),
        }
    }

    pub fn call<F>(&self, init: F) -> Result<()>
    where
        F: FnOnce(),
    {
        if self.state.load(Ordering::Acquire) == 2 {
            return Ok(());
        }
        if self
            .state
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            init();
            lock().lock()?;
            self.state.store(2, Ordering::Release);
            done().broadcast()?;
            lock().unlock()?;
            return Ok(());
        }
        lock().lock()?;
        while self.state.load(Ordering::Acquire) != 2 {
            done().wait(lock())?;
        }
        lock().unlock()
    }
}

fn lock() -> &'static Mutex {
    static LOCK: Mutex = Mutex::new();
    &LOCK
}

fn done() -> &'static Cond {
    static DONE: Cond = Cond::new();
    &DONE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_the_function_one_time() {
        let once = Once::new();
        let hits = AtomicU32::new(0);
        once.call(|| {
            hits.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
        once.call(|| {
            hits.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }
}
