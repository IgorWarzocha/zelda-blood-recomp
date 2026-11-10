//! Events the window thread forwards before the menu sees them.

use crate::map::KeyId;

/// SDL scancode. Not a [`KeyId`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Scancode(pub u32);

/// SDL mouse button index. Not a [`KeyId`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct MouseButton(pub u8);

/// Whole mouse counts since the last take. Host `y` grows downward.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MouseCounts {
    pub x: i32,
    pub y: i32,
}

/// Cursor capture. Focus loss is [`crate::window::Focus`], not this hold.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CursorHold {
    #[default]
    FollowsFocus,
    /// Released until a click in the window. `from_escape` restores capture when that menu closes.
    Released { from_escape: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HostEvent {
    Key {
        scancode: Scancode,
        down: bool,
        repeat: bool,
        /// SDL keymod bits (`SDL_KMOD_*`) at this event.
        mods: u16,
    },
    MouseButton {
        button: MouseButton,
        down: bool,
        x: f32,
        y: f32,
    },
    MouseMotion {
        x: f32,
        y: f32,
        xrel: f32,
        yrel: f32,
    },
    FocusGained,
    FocusLost,
}
