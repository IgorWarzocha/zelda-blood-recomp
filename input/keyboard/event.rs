//! Events the window thread forwards before the menu sees them.

use sdl3_sys::events::{
    SDL_EVENT_KEY_DOWN, SDL_EVENT_KEY_UP, SDL_EVENT_MOUSE_BUTTON_DOWN, SDL_EVENT_MOUSE_BUTTON_UP,
    SDL_EVENT_MOUSE_MOTION, SDL_EVENT_WINDOW_FOCUS_GAINED, SDL_EVENT_WINDOW_FOCUS_LOST, SDL_Event,
};

/// SDL scancode. Not a [`crate::map::KeyId`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Scancode(pub u32);

/// SDL mouse button index. Not a [`crate::map::KeyId`].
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

pub(crate) fn host_event(event: &SDL_Event) -> Option<HostEvent> {
    let kind = event.event_type();
    if kind == SDL_EVENT_KEY_DOWN || kind == SDL_EVENT_KEY_UP {
        let key = unsafe { event.key };
        return Some(HostEvent::Key {
            scancode: Scancode(key.scancode.0 as u32),
            down: kind == SDL_EVENT_KEY_DOWN,
            repeat: key.repeat,
            mods: key.r#mod.0,
        });
    }
    if kind == SDL_EVENT_MOUSE_BUTTON_DOWN || kind == SDL_EVENT_MOUSE_BUTTON_UP {
        let button = unsafe { event.button };
        return Some(HostEvent::MouseButton {
            button: MouseButton(button.button),
            down: kind == SDL_EVENT_MOUSE_BUTTON_DOWN,
            x: button.x,
            y: button.y,
        });
    }
    if kind == SDL_EVENT_MOUSE_MOTION {
        let motion = unsafe { event.motion };
        return Some(HostEvent::MouseMotion {
            x: motion.x,
            y: motion.y,
            xrel: motion.xrel,
            yrel: motion.yrel,
        });
    }
    if kind == SDL_EVENT_WINDOW_FOCUS_GAINED {
        return Some(HostEvent::FocusGained);
    }
    if kind == SDL_EVENT_WINDOW_FOCUS_LOST {
        return Some(HostEvent::FocusLost);
    }
    None
}
