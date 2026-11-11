//! One SDL event: keyboard first, then size, focus, and close.

use super::frame;
use super::hooks;
use super::thread::CLOSED;
use super::types::Focus;
use crate::keyboard::{self, HostEvent, KeyboardMouse, MouseButton, Scancode};
use crate::wake;
use sdl3_sys::events::{
    SDL_EVENT_DISPLAY_CURRENT_MODE_CHANGED, SDL_EVENT_KEY_DOWN, SDL_EVENT_KEY_UP,
    SDL_EVENT_MOUSE_BUTTON_DOWN, SDL_EVENT_MOUSE_BUTTON_UP, SDL_EVENT_MOUSE_MOTION, SDL_EVENT_QUIT,
    SDL_EVENT_WINDOW_CLOSE_REQUESTED, SDL_EVENT_WINDOW_DISPLAY_CHANGED,
    SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED, SDL_EVENT_WINDOW_FOCUS_GAINED,
    SDL_EVENT_WINDOW_FOCUS_LOST, SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED, SDL_EVENT_WINDOW_RESIZED,
    SDL_EVENT_WINDOW_RESTORED, SDL_Event,
};
use sdl3_sys::keycode::{SDL_KMOD_ALT, SDL_KMOD_CTRL, SDL_KMOD_GUI, SDL_KMOD_SHIFT};

pub fn handle_window(event: &super::types::WindowEvent) {
    use super::types::WindowEvent;
    match event {
        WindowEvent::Input(host) => {
            let mut keys = KeyboardMouse;
            keys.handle(host);
            toggle_fullscreen_on_bare_f11(host);
        }
        WindowEvent::PixelSizeChanged | WindowEvent::Resized | WindowEvent::Restored => {
            frame::note_geometry();
            hooks::dirty();
        }
        WindowEvent::DisplayChanged => {
            frame::note_display();
            hooks::dirty();
        }
        WindowEvent::Quit | WindowEvent::CloseRequested => {
            CLOSED.store(true, std::sync::atomic::Ordering::SeqCst);
            hooks::closed();
        }
    }
}

pub fn handle(event: &SDL_Event) {
    let raw = unsafe { event.r#type };
    if raw != 0 && raw == wake::id() {
        let mut keys = KeyboardMouse;
        keys.idle();
        return;
    }
    if let Some(host) = host_event(event) {
        let mut keys = KeyboardMouse;
        keys.handle(&host);
        toggle_fullscreen_on_bare_f11(&host);
    }
    let kind = event.event_type();
    if kind == SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED
        || kind == SDL_EVENT_WINDOW_RESIZED
        || kind == SDL_EVENT_WINDOW_RESTORED
    {
        frame::note_geometry();
        hooks::dirty();
    } else if kind == SDL_EVENT_WINDOW_DISPLAY_CHANGED
        || kind == SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED
        || kind == SDL_EVENT_DISPLAY_CURRENT_MODE_CHANGED
    {
        frame::note_display();
        hooks::dirty();
    } else if kind == SDL_EVENT_WINDOW_FOCUS_GAINED || kind == SDL_EVENT_WINDOW_FOCUS_LOST {
        let inn = kind == SDL_EVENT_WINDOW_FOCUS_GAINED;
        hooks::focus(if inn { Focus::In } else { Focus::Out });
    } else if kind == SDL_EVENT_QUIT || kind == SDL_EVENT_WINDOW_CLOSE_REQUESTED {
        CLOSED.store(true, std::sync::atomic::Ordering::SeqCst);
        hooks::closed();
    }
}

pub fn host_event(event: &SDL_Event) -> Option<HostEvent> {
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

/// Bare F11 toggles fullscreen. Shift, Ctrl, Alt, or GUI keeps the chord.
fn toggle_fullscreen_on_bare_f11(host: &HostEvent) {
    let HostEvent::Key {
        scancode,
        down,
        repeat,
        mods,
    } = *host
    else {
        return;
    };
    if down && !repeat && scancode == keyboard::f11() && !modifier_chord(mods) {
        frame::toggle_fullscreen();
    }
}

fn modifier_chord(mods: u16) -> bool {
    let mask = SDL_KMOD_SHIFT.0 | SDL_KMOD_CTRL.0 | SDL_KMOD_ALT.0 | SDL_KMOD_GUI.0;
    mods & mask != 0
}
