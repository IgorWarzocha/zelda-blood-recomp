//! Focus and minimized bits the cursor reads from any thread.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

static FOCUS: AtomicI32 = AtomicI32::new(-1);
static MINIMIZED: AtomicBool = AtomicBool::new(false);

pub fn set_focus(focused: Option<bool>) {
    let value = match focused {
        None => -1,
        Some(false) => 0,
        Some(true) => 1,
    };
    FOCUS.store(value, Ordering::SeqCst);
}

pub fn focus() -> Option<bool> {
    match FOCUS.load(Ordering::SeqCst) {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

pub fn set_minimized(minimized: bool) {
    MINIMIZED.store(minimized, Ordering::SeqCst);
}

pub fn minimized() -> bool {
    MINIMIZED.load(Ordering::SeqCst)
}
