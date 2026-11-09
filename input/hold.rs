//! Text-entry and menu gates. The cursor reads them without taking the sample lock.

use std::sync::atomic::{AtomicI32, Ordering};

use crate::envset;

pub static TEXT: AtomicI32 = AtomicI32::new(0);
pub static MENU: AtomicI32 = AtomicI32::new(0);

pub fn set_text(state: i32) {
    TEXT.store(state, Ordering::SeqCst);
}

pub fn set_menu(state: i32) {
    MENU.store(state, Ordering::SeqCst);
}

/// `1` while the flag blocks the game. `2` clears on the first poll with nothing held.
pub fn blocking(flag: &AtomicI32, buttons: u64) -> bool {
    let state = flag.load(Ordering::SeqCst);
    if state == 0 {
        return false;
    }
    let released = state == 2
        && buttons == 0
        && flag
            .compare_exchange(2, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
    !released
}

pub fn cursor_allowed() -> bool {
    TEXT.load(Ordering::SeqCst) != 1
        && MENU.load(Ordering::SeqCst) != 1
        && envset::mouse_sens() > 0.0
        && !envset::input_disabled()
}
