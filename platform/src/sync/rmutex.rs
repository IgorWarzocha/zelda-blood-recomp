//! Recursive mutex from `common.c`. `owner` is the holder's thread id, or 0
//! when free. Only the holder writes `depth`.

use std::sync::atomic::{AtomicU32, Ordering};

use super::Mutex;
use crate::{Result, thread};

#[derive(Debug)]
pub struct RMutex {
    mutex: Mutex,
    owner: AtomicU32,
    depth: AtomicU32,
}

impl Default for RMutex {
    fn default() -> Self {
        Self::new()
    }
}

impl RMutex {
    pub const fn new() -> Self {
        Self {
            mutex: Mutex::new(),
            owner: AtomicU32::new(0),
            depth: AtomicU32::new(0),
        }
    }

    pub fn lock(&self) -> Result<()> {
        let me = thread::thread_id()?;
        if self.owner.load(Ordering::Relaxed) == me {
            self.depth.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
        self.mutex.lock()?;
        self.owner.store(me, Ordering::Relaxed);
        self.depth.store(1, Ordering::Relaxed);
        Ok(())
    }

    pub fn unlock(&self) -> Result<()> {
        if self.depth.fetch_sub(1, Ordering::Relaxed) != 1 {
            return Ok(());
        }
        self.owner.store(0, Ordering::Relaxed);
        self.mutex.unlock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holder_locks_again_and_the_last_unlock_releases() {
        let mutex = RMutex::new();
        mutex.lock().unwrap();
        mutex.lock().unwrap();
        mutex.unlock().unwrap();
        mutex.unlock().unwrap();
        assert!(mutex.mutex.try_lock().unwrap());
        mutex.mutex.unlock().unwrap();
    }
}
