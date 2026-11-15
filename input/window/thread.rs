//! SDL video lives on this thread. Other threads post jobs and wake it.

use std::sync::atomic::{AtomicBool, Ordering};

use sdl3_sys::events::{SDL_Event, SDL_RegisterEvents, SDL_WaitEventTimeout};
use sdl3_sys::hints::{SDL_HINT_APP_ID, SDL_HINT_VIDEO_ALLOW_SCREENSAVER, SDL_SetHint};
use sdl3_sys::init::{SDL_INIT_VIDEO, SDL_Init};
use sdl3_sys::version::{
    SDL_GetVersion, SDL_VERSIONNUM_MAJOR, SDL_VERSIONNUM_MICRO, SDL_VERSIONNUM_MINOR,
};
use sdl3_sys::video::SDL_GetCurrentVideoDriver;
use sdl3_sys::vulkan::SDL_Vulkan_LoadLibrary;

use super::dispatch;
use super::log::{c_string, sdl_error};
use super::slot;
use crate::keyboard::KeyboardMouse;
use crate::wake;

pub static VIDEO_OK: AtomicBool = AtomicBool::new(false);
pub static CLOSED: AtomicBool = AtomicBool::new(false);
pub(super) static LOADING: AtomicBool = AtomicBool::new(false);

pub fn ensure() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        if std::thread::Builder::new()
            .name("window".into())
            .spawn(main)
            .is_err()
        {
            eprintln!("gfx: cannot start the window thread");
            slot::mark_video();
        }
    });
    slot::wait_video();
}

fn main() {
    slot::set_thread(std::thread::current().id());
    // Safety: this is the thread that owns SDL video. Hints are set before init.
    // The event is a local SDL_Event; WaitEventTimeout writes into it.
    unsafe {
        SDL_SetHint(
            SDL_HINT_APP_ID,
            if LOADING.load(Ordering::Acquire) {
                c"zelda-rust-preparation".as_ptr()
            } else {
                c"zelda-rust-recomp".as_ptr()
            },
        );
        SDL_SetHint(SDL_HINT_VIDEO_ALLOW_SCREENSAVER, c"0".as_ptr());
        if !SDL_Init(SDL_INIT_VIDEO) {
            eprintln!("gfx: SDL video init failed ({})", sdl_error());
        } else if !LOADING.load(Ordering::Acquire) && !SDL_Vulkan_LoadLibrary(std::ptr::null()) {
            eprintln!("gfx: SDL cannot load Vulkan ({})", sdl_error());
        } else {
            wake::set_event(SDL_RegisterEvents(1));
            let version = SDL_GetVersion();
            eprintln!(
                "gfx: SDL {}.{}.{}, video driver {}",
                SDL_VERSIONNUM_MAJOR(version),
                SDL_VERSIONNUM_MINOR(version),
                SDL_VERSIONNUM_MICRO(version),
                c_string(SDL_GetCurrentVideoDriver())
            );
            VIDEO_OK.store(true, Ordering::Release);
            crate::keyboard::set_video(true);
        }
    }
    slot::mark_video();
    if !VIDEO_OK.load(Ordering::Acquire) {
        return;
    }
    loop {
        slot::drain();
        let mut event = SDL_Event::default();
        let arrived = unsafe { SDL_WaitEventTimeout(&mut event, 100) };
        if arrived {
            dispatch::handle(&event);
        } else {
            let mut keyboard = KeyboardMouse;
            keyboard.idle();
        }
        super::hooks::tick();
    }
}
