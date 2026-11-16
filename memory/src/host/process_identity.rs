//! Process identity for nonfaulting self I/O.
//!
//! Runtime process launches use posix_spawn and exec. A libc-fork child disables
//! reuse until exec, so it cannot address the parent's memory through this cache.
use std::{
    os::raw::c_int,
    sync::atomic::{AtomicI32, Ordering},
};

const INITIALIZING: c_int = -1;
const UNCACHED: c_int = -2;
static PID: AtomicI32 = AtomicI32::new(0);

#[allow(unknown_lints, missing_unsafe_on_extern)]
unsafe extern "C" {
    fn pthread_atfork(
        prepare: Option<extern "C" fn()>,
        parent: Option<extern "C" fn()>,
        child: Option<extern "C" fn()>,
    ) -> c_int;
}

#[inline]
pub(super) fn current() -> c_int {
    let pid = PID.load(Ordering::Acquire);
    if pid > 0 {
        return pid;
    }
    if pid == 0
        && PID
            .compare_exchange(0, INITIALIZING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        return initialize();
    }
    // Never wait for an initializer that a forked child might not have inherited.
    std::process::id() as c_int
}

#[cold]
fn initialize() -> c_int {
    // The callback has static lifetime and only performs a lock-free atomic store.
    let registered = unsafe { pthread_atfork(None, None, Some(after_fork)) } == 0;
    let pid = std::process::id() as c_int;
    if registered {
        // A child callback can disable reuse while initialization is in progress.
        // Do not replace that decision with state inherited from the parent.
        let _ = PID.compare_exchange(INITIALIZING, pid, Ordering::Release, Ordering::Relaxed);
    } else {
        PID.store(UNCACHED, Ordering::Release);
    }
    pid
}

extern "C" fn after_fork() {
    PID.store(UNCACHED, Ordering::Release);
}
