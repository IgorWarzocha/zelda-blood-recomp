//! Synthetic events, handled on the window thread before return.

use sdl3_sys::events::{
    SDL_EVENT_KEY_DOWN, SDL_EVENT_KEY_UP, SDL_EVENT_MOUSE_BUTTON_DOWN, SDL_EVENT_MOUSE_BUTTON_UP,
    SDL_EVENT_WINDOW_FOCUS_GAINED, SDL_EVENT_WINDOW_FOCUS_LOST, SDL_Event,
};
use sdl3_sys::keycode::SDLK_ESCAPE;
use sdl3_sys::mouse::SDL_BUTTON_LEFT;
use sdl3_sys::scancode::SDL_SCANCODE_ESCAPE;
use sdl3_sys::video::{SDL_GetWindowID, SDL_Window};

use super::dispatch;
use super::slot;
use super::types::{Focus, ProbeClick};

pub fn focus(focus: Focus) {
    slot::call((), move || {
        let mut event = SDL_Event::default();
        let kind = if focus == Focus::In {
            SDL_EVENT_WINDOW_FOCUS_GAINED
        } else {
            SDL_EVENT_WINDOW_FOCUS_LOST
        };
        unsafe {
            event.window.r#type = kind;
            event.window.windowID = SDL_GetWindowID(raw());
        }
        dispatch::handle(&event);
    });
}

pub fn escape() {
    key(true);
    key(false);
}

pub fn click(where_: ProbeClick) -> bool {
    if where_ == ProbeClick::ActivateTitleBar {
        return false;
    }
    button(true);
    button(false);
    true
}

fn key(down: bool) {
    slot::call((), move || {
        let mut event = SDL_Event::default();
        unsafe {
            event.key.r#type = if down {
                SDL_EVENT_KEY_DOWN
            } else {
                SDL_EVENT_KEY_UP
            };
            event.key.scancode = SDL_SCANCODE_ESCAPE;
            event.key.key = SDLK_ESCAPE;
            event.key.down = down;
            event.key.windowID = SDL_GetWindowID(raw());
        }
        dispatch::handle(&event);
    });
}

fn button(down: bool) {
    slot::call((), move || {
        let mut event = SDL_Event::default();
        unsafe {
            event.button.r#type = if down {
                SDL_EVENT_MOUSE_BUTTON_DOWN
            } else {
                SDL_EVENT_MOUSE_BUTTON_UP
            };
            event.button.button = SDL_BUTTON_LEFT as u8;
            event.button.down = down;
            event.button.windowID = SDL_GetWindowID(raw());
        }
        dispatch::handle(&event);
    });
}

fn raw() -> *mut SDL_Window {
    slot::window_ptr() as *mut SDL_Window
}
