//! SDL keyboard, mouse, and cursor.
//!
//! The window thread delivers events. Any thread may read them. Esc, F8, and
//! focus are not key ids. F8 is the flight-recorder key.

mod chars;
mod device;
mod event;
mod scancode;

pub use event::{CursorHold, HostEvent, MouseButton, MouseCounts, Scancode};

use crate::map::KeyId;
use device::shared;

pub(crate) use chars::set_video;
pub(crate) use device::install_relative;
pub(crate) use scancode::{escape, f11, flight};

/// Held keys, relative mouse counts, and cursor capture for the game window.
pub struct KeyboardMouse;

impl KeyboardMouse {
    pub fn new() -> Self {
        drop(shared());
        Self
    }

    /// The game window exists. Window thread, or any thread once the window is up.
    pub fn attach_window(&mut self) {
        let focused = crate::view::focus().unwrap_or(false);
        shared().attach(focused);
    }

    pub fn handle(&mut self, event: &HostEvent) {
        shared().handle(event);
    }

    pub fn idle(&mut self) {
        shared().idle();
    }

    pub fn foreground(&self) -> bool {
        shared().focused
    }

    pub fn key_down(&self, key: KeyId) -> bool {
        key != KeyId::NONE && shared().held.get(key.index()).copied().unwrap_or(false)
    }

    pub fn escape_down(&self) -> bool {
        shared().escape
    }

    /// F1 opens the menu. It is not a [`KeyId`].
    pub fn f1_down(&self) -> bool {
        shared().f1
    }

    /// F10 cycles the performance overlay. It is not a [`KeyId`].
    pub fn f10_down(&self) -> bool {
        shared().f10
    }

    /// Last absolute pointer position in window pixels.
    pub fn pointer(&self) -> (f32, f32) {
        shared().pointer
    }

    pub fn captured(&self) -> bool {
        shared().captured
    }

    pub fn take_mouse_delta(&mut self) -> MouseCounts {
        std::mem::take(&mut shared().mouse)
    }

    pub fn cursor_update(&self) {
        let mut keys = shared();
        keys.pending = true;
        crate::wake::poke();
    }

    pub fn menu_closed(&self) {
        let mut keys = shared();
        if matches!(keys.cursor, CursorHold::Released { from_escape: true }) {
            keys.cursor = CursorHold::FollowsFocus;
        }
        keys.pending = true;
        crate::wake::poke();
    }

    pub fn cursor_suspend(&self, on: bool) {
        let mut keys = shared();
        keys.suspended = on;
        keys.pending = true;
        crate::wake::poke();
    }

    pub fn cursor_released(&self) -> bool {
        matches!(shared().cursor, CursorHold::Released { .. })
    }

    pub fn flight_key(&self) -> bool {
        let keys = shared();
        keys.focused && keys.flight
    }

    pub fn key_char(&self, key: KeyId) -> Option<char> {
        chars::key_char(key)
    }
}

pub(crate) fn snapshot_keys(out: &mut [bool; crate::map::KEY_COUNT]) {
    *out = shared().held;
}
