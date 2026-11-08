//! SDL keyboard, mouse, and cursor. The window thread delivers events; any thread may read them.
//!
//! Esc, F8, and focus are not [`super::map::KeyId`]s. F8 is the flight-recorder key.
#![allow(dead_code, unused_variables)]

use super::map::{KeyId, KEY_COUNT};

/// SDL scancode. Not a [`KeyId`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Scancode(pub u32);

/// SDL mouse button index. Not a [`KeyId`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct MouseButton(pub u8);

/// Whole mouse counts since the last take. Up is negative `y` from the host.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MouseCounts {
    pub x: i32,
    pub y: i32,
}

/// Cursor capture. Focus loss is [`super::window::Focus`], not this hold.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CursorHold {
    /// Capture follows focus, the menu, and text entry.
    #[default]
    FollowsFocus,
    /// Released until a click in the window. `from_escape` restores capture when that menu closes.
    Released { from_escape: bool },
}

/// Events [`super::window`] forwards before the menu sees them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HostEvent {
    Key {
        scancode: Scancode,
        down: bool,
        repeat: bool,
    },
    MouseButton { button: MouseButton, down: bool },
    MouseMotion { xrel: f32, yrel: f32 },
    FocusGained,
    FocusLost,
}

/// Held keys, relative mouse counts, and cursor capture for the game window.
pub struct KeyboardMouse {
    held: [bool; KEY_COUNT],
    escape: bool,
    flight: bool,
    focused: bool,
    pending_mouse: MouseCounts,
    captured: bool,
    cursor: CursorHold,
    suspended: bool,
}

impl KeyboardMouse {
    pub fn new() -> Self {
        super::pending("keyboard")
    }

    /// The game window exists. Window thread.
    pub fn attach_window(&mut self) {
        super::pending("keyboard")
    }

    /// Every window event, first. Window thread.
    pub fn handle(&mut self, event: &HostEvent) {
        super::pending("keyboard")
    }

    /// No event arrived. Applies a cursor change requested from another thread.
    pub fn idle(&mut self) {
        super::pending("keyboard")
    }

    /// The game window is in front, so keys count.
    pub fn foreground(&self) -> bool {
        super::pending("keyboard")
    }

    pub fn key_down(&self, key: KeyId) -> bool {
        super::pending("keyboard")
    }

    pub fn escape_down(&self) -> bool {
        super::pending("keyboard")
    }

    pub fn captured(&self) -> bool {
        super::pending("keyboard")
    }

    /// Raw counts since the last call, then zeroes them.
    pub fn take_mouse_delta(&mut self) -> MouseCounts {
        super::pending("keyboard")
    }

    /// `cursor_allowed` may have changed. Any thread; the window thread applies it.
    pub fn cursor_update(&self) {
        super::pending("keyboard")
    }

    /// The menu closed: a capture Esc gave up comes back.
    pub fn menu_closed(&self) {
        super::pending("keyboard")
    }

    /// Releases the cursor around an F11 window change, then captures again.
    pub fn cursor_suspend(&self, on: bool) {
        super::pending("keyboard")
    }

    pub fn cursor_released(&self) -> bool {
        super::pending("keyboard")
    }

    /// F8 held while the game window is in front.
    pub fn flight_key(&self) -> bool {
        super::pending("keyboard")
    }

    /// Character on a punctuation key in the active layout. `None` for any other key.
    pub fn key_char(&self, key: KeyId) -> Option<char> {
        super::pending("keyboard")
    }
}
