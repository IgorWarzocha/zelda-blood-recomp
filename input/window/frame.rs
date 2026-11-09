//! Pixel size, fullscreen, density, and the monitor refresh rate.

use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use sdl3_sys::video::{
    SDL_GetCurrentDisplayMode, SDL_GetDisplayForWindow, SDL_GetWindowDisplayScale,
    SDL_GetWindowFlags, SDL_GetWindowPixelDensity, SDL_GetWindowSizeInPixels,
    SDL_SetWindowFullscreen, SDL_SetWindowSize, SDL_SyncWindow, SDL_WINDOW_FULLSCREEN,
    SDL_WINDOW_HIDDEN, SDL_WINDOW_MINIMIZED, SDL_Window,
};

use super::hooks;
use super::log::sdl_error;
use super::slot;
use crate::envset;
use crate::keyboard::KeyboardMouse;
use crate::view;

static DENSITY_MILLI: AtomicI32 = AtomicI32::new(1000);
static REFRESH_BITS: AtomicU64 = AtomicU64::new(0);

pub fn density() -> f64 {
    f64::from(DENSITY_MILLI.load(Ordering::Relaxed)) / 1000.0
}

pub fn refresh_hz() -> Option<f64> {
    let bits = REFRESH_BITS.load(Ordering::Relaxed);
    let hz = f64::from_bits(bits);
    (hz > 0.0).then_some(hz)
}

pub fn dpi(window: *mut SDL_Window) -> u32 {
    if window.is_null() {
        return 96;
    }
    // Safety: `window` is the process window, kept for the process lifetime.
    let scale = unsafe { SDL_GetWindowDisplayScale(window) };
    if scale > 0.0 {
        (scale * 96.0 + 0.5) as u32
    } else {
        96
    }
}

pub fn client_size(window: *mut SDL_Window) -> (i32, i32) {
    if window.is_null() {
        return (0, 0);
    }
    let mut width = 0;
    let mut height = 0;
    unsafe { SDL_GetWindowSizeInPixels(window, &mut width, &mut height) };
    (width, height)
}

pub fn is_minimized(window: *mut SDL_Window) -> bool {
    if window.is_null() {
        return false;
    }
    let flags = unsafe { SDL_GetWindowFlags(window) };
    let hidden = (flags & (SDL_WINDOW_MINIMIZED | SDL_WINDOW_HIDDEN)).0 != 0;
    view::set_minimized(hidden);
    hidden
}

pub fn is_fullscreen(window: *mut SDL_Window) -> bool {
    !window.is_null() && (unsafe { SDL_GetWindowFlags(window) } & SDL_WINDOW_FULLSCREEN).0 != 0
}

pub fn note_geometry() {
    let window = slot::window_ptr() as *mut SDL_Window;
    if window.is_null() {
        return;
    }
    let density = unsafe { SDL_GetWindowPixelDensity(window) };
    let milli = ((if density > 0.0 { density } else { 1.0 }) * 1000.0 + 0.5) as i32;
    DENSITY_MILLI.store(milli, Ordering::Relaxed);
    view::set_minimized(is_minimized(window));
}

pub fn note_display() {
    note_geometry();
    let window = slot::window_ptr() as *mut SDL_Window;
    if window.is_null() {
        return;
    }
    let mode = unsafe { SDL_GetCurrentDisplayMode(SDL_GetDisplayForWindow(window)) };
    let hz = if mode.is_null() {
        0.0
    } else {
        let mode = unsafe { &*mode };
        if mode.refresh_rate_denominator != 0 {
            f64::from(mode.refresh_rate_numerator) / f64::from(mode.refresh_rate_denominator)
        } else {
            f64::from(mode.refresh_rate)
        }
    };
    REFRESH_BITS.store(hz.to_bits(), Ordering::Relaxed);
    if hz > 0.0 {
        hooks::refresh(hz);
    }
}

pub fn toggle_fullscreen() {
    let window = slot::window_ptr() as *mut SDL_Window;
    if window.is_null() {
        return;
    }
    set_fullscreen(window, !is_fullscreen(window));
    let on = is_fullscreen(window);
    envset::set("FULLSCREEN", if on { "1" } else { "0" });
    {
        let mut applied = applied();
        applied.fullscreen = on;
    }
    eprintln!(
        "input: TOTK_FULLSCREEN is kept for this process; totk.ini belongs to the settings crate"
    );
}

pub fn set_fullscreen(window: *mut SDL_Window, on: bool) {
    let mut keys = KeyboardMouse;
    keys.cursor_suspend(true);
    if !unsafe { SDL_SetWindowFullscreen(window, on) } {
        eprintln!("gfx: fullscreen failed ({})", sdl_error());
    }
    unsafe { SDL_SyncWindow(window) };
    keys.cursor_suspend(false);
}

pub fn set_pixel_size(window: *mut SDL_Window, width: i32, height: i32) {
    let mut scale = unsafe { SDL_GetWindowDisplayScale(window) };
    if !(scale > 0.0) {
        scale = 1.0;
    }
    unsafe {
        SDL_SetWindowSize(
            window,
            (width as f32 / scale + 0.5) as i32,
            (height as f32 / scale + 0.5) as i32,
        );
    }
}

pub fn apply_settings() {
    let window = slot::window_ptr() as *mut SDL_Window;
    if window.is_null() {
        return;
    }
    let size = envset::value("WINDOW_SIZE");
    let fullscreen = envset::boolean("FULLSCREEN");
    let mut applied = applied();
    let size_changed = size != applied.size;
    let fullscreen_changed = fullscreen != applied.fullscreen;
    applied.size = size;
    applied.fullscreen = fullscreen;
    let fullscreen_now = is_fullscreen(window);
    if size_changed {
        let (width, height) = envset::window_size();
        if fullscreen_now {
            set_fullscreen(window, false);
        }
        set_pixel_size(window, width, height);
        if fullscreen_now || (fullscreen && !fullscreen_changed) {
            set_fullscreen(window, true);
        }
    }
    if fullscreen_changed && fullscreen != is_fullscreen(window) {
        set_fullscreen(window, fullscreen);
    }
}

struct Applied {
    size: String,
    fullscreen: bool,
}

fn applied() -> std::sync::MutexGuard<'static, Applied> {
    static APPLIED: OnceLock<Mutex<Applied>> = OnceLock::new();
    APPLIED
        .get_or_init(|| {
            Mutex::new(Applied {
                size: String::new(),
                fullscreen: false,
            })
        })
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

pub fn remember(size: String, fullscreen: bool) {
    let mut applied = applied();
    applied.size = size;
    applied.fullscreen = fullscreen;
}

pub fn monitor_size(window: *mut SDL_Window) -> Option<(i32, i32)> {
    if window.is_null() {
        return None;
    }
    let mode = unsafe { SDL_GetCurrentDisplayMode(SDL_GetDisplayForWindow(window)) };
    if mode.is_null() {
        return None;
    }
    let mode = unsafe { &*mode };
    Some((
        (mode.w as f32 * mode.pixel_density + 0.5) as i32,
        (mode.h as f32 * mode.pixel_density + 0.5) as i32,
    ))
}
