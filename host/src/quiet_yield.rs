//! Bounded lock elision after a real SleepThread yield retained its core.
//! New eligible work is rechecked when the fixed 50 µs window expires. Other
//! SVCs and actual core loss invalidate both the window and staged admission.

use std::cell::Cell;
use std::sync::atomic::{Ordering, fence};
use std::time::{Duration, Instant};

use kernel::ThreadId;

const QUIET: Duration = Duration::from_micros(50);

#[derive(Clone, Copy)]
struct Window {
    thread: ThreadId,
    until: Instant,
}

thread_local! {
    static WINDOW: Cell<Option<Window>> = const { Cell::new(None) };
    static STAGED: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn is_yield(timeout_ns: u64) -> bool {
    (-2..=0).contains(&(timeout_ns as i64))
}

pub(crate) fn admit(thread: ThreadId) -> bool {
    WINDOW.with(|window| {
        window
            .get()
            .is_some_and(|open| open.thread == thread && Instant::now() < open.until)
    })
}

pub(crate) fn barrier() {
    fence(Ordering::SeqCst);
}

pub(crate) fn disarm() {
    STAGED.with(|staged| staged.set(false));
    WINDOW.with(|window| window.set(None));
}

/// A locked yield can arm a window only after its final checkpoint kept it.
pub(crate) fn stage(kept: bool) {
    STAGED.with(|staged| staged.set(kept));
}

pub(crate) fn commit(thread: ThreadId) {
    let kept = STAGED.with(|staged| staged.replace(false));
    WINDOW.with(|window| {
        window.set(kept.then(|| Window {
            thread,
            until: Instant::now() + QUIET,
        }));
    });
}
