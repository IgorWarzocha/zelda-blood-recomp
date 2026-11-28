//! SDL video startup and event dispatch. Other threads post jobs and wake it.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use sdl3_sys::events::{
    SDL_EVENT_DISPLAY_CURRENT_MODE_CHANGED, SDL_EVENT_QUIT, SDL_EVENT_WINDOW_CLOSE_REQUESTED,
    SDL_EVENT_WINDOW_DISPLAY_CHANGED, SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED,
    SDL_EVENT_WINDOW_FOCUS_GAINED, SDL_EVENT_WINDOW_FOCUS_LOST, SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED,
    SDL_EVENT_WINDOW_RESIZED, SDL_EVENT_WINDOW_RESTORED, SDL_Event, SDL_RegisterEvents,
    SDL_PushEvent, SDL_WaitEventTimeout,
};
use sdl3_sys::hints::{SDL_HINT_APP_ID, SDL_HINT_VIDEO_ALLOW_SCREENSAVER, SDL_SetHint};
use sdl3_sys::init::{SDL_INIT_VIDEO, SDL_Init};
use sdl3_sys::version::{
    SDL_GetVersion, SDL_VERSIONNUM_MAJOR, SDL_VERSIONNUM_MICRO, SDL_VERSIONNUM_MINOR,
};
use sdl3_sys::keycode::{SDL_KMOD_ALT, SDL_KMOD_CTRL, SDL_KMOD_GUI, SDL_KMOD_SHIFT};
use sdl3_sys::mouse::SDL_SetWindowRelativeMouseMode;
use sdl3_sys::video::{
    SDL_CreateWindow, SDL_GetCurrentVideoDriver, SDL_GetWindowFlags, SDL_SyncWindow,
    SDL_WINDOW_HIGH_PIXEL_DENSITY, SDL_WINDOW_INPUT_FOCUS, SDL_WINDOW_RESIZABLE, SDL_WINDOW_VULKAN,
    SDL_Window,
};
use sdl3_sys::vulkan::SDL_Vulkan_LoadLibrary;

use super::{frame, hooks, slot};
use super::log::{c_string, sdl_error};
use super::types::{Focus, WindowEvent};
use crate::envset;
use crate::keyboard::{self, HostEvent, KeyboardMouse, host_event};
use crate::view;

pub static VIDEO_OK: AtomicBool = AtomicBool::new(false);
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
        SDL_SetHint(SDL_HINT_APP_ID, c"zelda-rust-recomp".as_ptr());
        SDL_SetHint(SDL_HINT_VIDEO_ALLOW_SCREENSAVER, c"0".as_ptr());
        if !SDL_Init(SDL_INIT_VIDEO) {
            eprintln!("gfx: SDL video init failed ({})", sdl_error());
        } else if !LOADING.load(Ordering::Acquire) && !SDL_Vulkan_LoadLibrary(std::ptr::null()) {
            eprintln!("gfx: SDL cannot load Vulkan ({})", sdl_error());
        } else {
            WAKE_EVENT.store(SDL_RegisterEvents(1), Ordering::Release);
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
            handle(&event);
        } else {
            let mut keyboard = KeyboardMouse;
            keyboard.idle();
        }
        hooks::tick();
    }
}

pub(super) fn open_window() -> bool {
    let (width, height) = envset::window_size();
    // Safety: called on the video thread. The title is a static C string.
    let window = unsafe {
        SDL_CreateWindow(
            c"Zelda Rust Recomp".as_ptr(),
            width,
            height,
            (if LOADING.load(Ordering::Acquire) {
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
    hooks::focus(if focused {
        Focus::In
    } else {
        Focus::Out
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

pub(super) fn handle_window(event: &WindowEvent) {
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
            super::close::request();
            hooks::closed();
        }
    }
}

pub(super) fn handle(event: &SDL_Event) {
    let raw = unsafe { event.r#type };
    if raw != 0 && raw == wake_event() {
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
        super::close::request();
        hooks::closed();
    }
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

static WAKE_EVENT: AtomicU32 = AtomicU32::new(0);

fn wake_event() -> u32 {
    WAKE_EVENT.load(Ordering::Acquire)
}

/// Wake the window thread so a cursor change is not stuck behind `SDL_WaitEvent`.
pub(crate) fn wake() {
    let id = wake_event();
    if id == 0 {
        return;
    }
    // Safety: the event is zeroed, then only the user-event type is set. PushEvent
    // copies it onto SDL's queue and does not keep the pointer.
    unsafe {
        let mut event = SDL_Event::default();
        event.user.r#type = id;
        SDL_PushEvent(&mut event);
    }
}
