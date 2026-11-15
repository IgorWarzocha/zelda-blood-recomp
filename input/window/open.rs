//! Create the game window on the video thread.

use sdl3_sys::mouse::SDL_SetWindowRelativeMouseMode;
use sdl3_sys::video::{
    SDL_CreateWindow, SDL_GetWindowFlags, SDL_SyncWindow, SDL_WINDOW_HIGH_PIXEL_DENSITY,
    SDL_WINDOW_INPUT_FOCUS, SDL_WINDOW_RESIZABLE, SDL_WINDOW_VULKAN, SDL_Window,
};

use super::frame;
use super::log::sdl_error;
use super::slot;
use crate::envset;
use crate::keyboard::{self, KeyboardMouse};
use crate::view;

pub fn open() -> bool {
    let (width, height) = envset::window_size();
    // Safety: called on the video thread. The title is a static C string.
    let window = unsafe {
        SDL_CreateWindow(
            c"Zelda Rust Recomp".as_ptr(),
            width,
            height,
            (if super::thread::LOADING.load(std::sync::atomic::Ordering::Acquire) {
                SDL_WINDOW_RESIZABLE
            } else {
                SDL_WINDOW_VULKAN | SDL_WINDOW_RESIZABLE
            }) | SDL_WINDOW_HIGH_PIXEL_DENSITY,
        )
    };
    if window.is_null() {
        eprintln!("gfx: SDL_CreateWindow failed ({})", sdl_error());
        return false;
    }
    slot::store_window(window as usize);
    frame::set_pixel_size(window, width, height);
    frame::note_geometry();
    frame::remember(envset::value("WINDOW_SIZE"), envset::boolean("FULLSCREEN"));
    frame::note_display();
    if envset::get("BACKGROUND_WINDOW").is_some() {
        eprintln!("gfx: TOTK_BACKGROUND_WINDOW has no effect with SDL windows");
    }
    if envset::boolean("FULLSCREEN") {
        frame::set_fullscreen(window, true);
    }
    unsafe { SDL_SyncWindow(window) };
    let focused = (unsafe { SDL_GetWindowFlags(window) } & SDL_WINDOW_INPUT_FOCUS).0 != 0;
    view::set_focus(Some(focused));
    super::hooks::focus(if focused {
        super::types::Focus::In
    } else {
        super::types::Focus::Out
    });
    keyboard::install_relative(set_relative);
    let mut keys = KeyboardMouse;
    keys.attach_window();
    true
}

fn set_relative(want: bool) -> bool {
    let window = slot::window_ptr() as *mut SDL_Window;
    if window.is_null() {
        return false;
    }
    // Safety: the window pointer is the one this thread created.
    unsafe { SDL_SetWindowRelativeMouseMode(window, want) }
}
