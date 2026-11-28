//! Thread identity.

use crate::{Result, os};

/// Kernel thread id (`gettid`).
pub fn thread_id() -> Result<u32> {
    let tid = unsafe { libc::syscall(libc::SYS_gettid) };
    if tid <= 0 {
        return os::fail();
    }
    Ok(tid as u32)
}
