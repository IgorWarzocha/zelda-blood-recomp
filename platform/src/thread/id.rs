//! Cached kernel thread id. `gettid` is a syscall, and the recursive lock asks
//! on every acquire.

use std::cell::Cell;

use crate::{Result, os};

pub fn thread_id() -> Result<u32> {
    thread_local! {
        static TID: Cell<u32> = const { Cell::new(0) };
    }
    TID.with(|slot| {
        let current = slot.get();
        if current != 0 {
            return Ok(current);
        }
        let id = os::gettid();
        slot.set(id);
        Ok(id)
    })
}
