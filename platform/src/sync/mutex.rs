//! Reader-writer futex. Bit 31 is the writer, bit 30 marks sleepers, and
//! bits 0–29 count readers. Readers do not enter while the sleeper bit is
//! set, so a waiting writer is not starved. Zero is unlocked.

use std::sync::atomic::{AtomicU32, Ordering};

use super::futex;
use crate::Result;

const WRITER: u32 = 0x8000_0000;
const SLEEP: u32 = 0x4000_0000;
const READERS: u32 = 0x3fff_ffff;
const SPINS: i32 = 64;

/// Exclusive or shared lock. Not recursive.
#[derive(Debug)]
pub struct Mutex {
    word: AtomicU32,
}

impl Default for Mutex {
    fn default() -> Self {
        Self::new()
    }
}

impl Mutex {
    pub const fn new() -> Self {
        Self {
            word: AtomicU32::new(0),
        }
    }

    pub fn lock(&self) -> Result<()> {
        self.acquire(WRITER | READERS, |state| state | WRITER)
    }

    /// `true` when the exclusive lock was acquired.
    pub fn try_lock(&self) -> Result<bool> {
        Ok(self.try_acquire(WRITER | READERS, |state| state | WRITER))
    }

    pub fn unlock(&self) -> Result<()> {
        let state = self.word.fetch_and(!WRITER, Ordering::Release);
        if state & SLEEP != 0 {
            wake(&self.word);
        }
        Ok(())
    }

    pub fn lock_shared(&self) -> Result<()> {
        self.acquire(WRITER | SLEEP, |state| state + 1)
    }

    pub fn try_lock_shared(&self) -> Result<bool> {
        Ok(self.try_acquire(WRITER | SLEEP, |state| state + 1))
    }

    pub fn unlock_shared(&self) -> Result<()> {
        let now = self.word.fetch_sub(1, Ordering::Release).wrapping_sub(1);
        if now & READERS == 0 && now & SLEEP != 0 {
            wake(&self.word);
        }
        Ok(())
    }

    fn acquire(&self, block: u32, claim: fn(u32) -> u32) -> Result<()> {
        let mut spin = 0;
        loop {
            let state = self.word.load(Ordering::Relaxed);
            if state & block == 0 {
                if self
                    .word
                    .compare_exchange_weak(
                        state,
                        claim(state),
                        Ordering::Acquire,
                        Ordering::Relaxed,
                    )
                    .is_ok()
                {
                    return Ok(());
                }
                continue;
            }
            if spin < SPINS {
                spin += 1;
                std::hint::spin_loop();
            } else {
                sleep(&self.word, state);
            }
        }
    }

    fn try_acquire(&self, block: u32, claim: fn(u32) -> u32) -> bool {
        let mut state = self.word.load(Ordering::Relaxed);
        while state & block == 0 {
            match self.word.compare_exchange_weak(
                state,
                claim(state),
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(current) => state = current,
            }
        }
        false
    }
}

/// Sets the sleeper bit and waits while the word still equals that value.
fn sleep(word: &AtomicU32, seen: u32) {
    let mut current = seen;
    if seen & SLEEP == 0
        && word
            .compare_exchange(seen, seen | SLEEP, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    if seen & SLEEP == 0 {
        current = seen | SLEEP;
    }
    futex::wait(word.as_ptr(), current, std::ptr::null());
}

fn wake(word: &AtomicU32) {
    word.fetch_and(!SLEEP, Ordering::Relaxed);
    futex::wake(word.as_ptr(), libc::c_int::MAX as u32);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn exclusive_lock_excludes_another_thread() {
        let mutex = Arc::new(Mutex::new());
        let entered = Arc::new(AtomicBool::new(false));
        mutex.lock().unwrap();
        let waiter_mutex = Arc::clone(&mutex);
        let waiter_entered = Arc::clone(&entered);
        let waiter = std::thread::spawn(move || {
            waiter_mutex.lock().unwrap();
            waiter_entered.store(true, Ordering::Release);
            waiter_mutex.unlock().unwrap();
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!entered.load(Ordering::Acquire));
        mutex.unlock().unwrap();
        waiter.join().unwrap();
        assert!(entered.load(Ordering::Acquire));
    }
}
