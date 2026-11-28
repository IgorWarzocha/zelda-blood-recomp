//! SDL game window and its thread.
//!
//! Video calls run on the thread that initialised video. The swapchain stays
//! with the presenter. Keyboard and mouse events go to [`crate::keyboard`] first.

mod api;
mod frame;
mod loading;
pub(crate) mod pad;
mod pad_devices;
pub(crate) mod pad_read;
pub(crate) mod pad_scan;
mod slot;
mod steam_pads;
mod surface;
mod switch_rumble;
mod thread;
mod virtual_pad;

pub use api::GameWindow;
pub use hooks::{Presenter, set_tick};
pub use types::{ClientSize, Focus, GraphicsPtr, PixelDensity, WindowEvent};
pub(crate) use thread::wake;

mod close {
use std::sync::atomic::{AtomicBool, Ordering};

use platform::sync::{Notifications, Subscription};

static CLOSED: AtomicBool = AtomicBool::new(false);
static CHANGED: Notifications = Notifications::new();

pub(super) fn request() {
    if !CLOSED.swap(true, Ordering::AcqRel) {
        eprintln!("host.shutdown phase=window-close-published");
    }
    CHANGED.notify();
}

pub(super) fn requested() -> bool {
    CLOSED.load(Ordering::Acquire)
}

pub(super) fn reset() {
    CLOSED.store(false, Ordering::Release);
}

pub(super) fn subscribe(callback: impl Fn() + Send + Sync + 'static) -> Subscription {
    // The sticky flag covers a request published before registration. A
    // concurrent close may call twice; cancellation consumers are idempotent.
    let callback = std::sync::Arc::new(callback);
    let delivery = callback.clone();
    let subscription = CHANGED.subscribe(move || delivery());
    if requested() {
        callback();
    }
    subscription
}
}

mod log {
// SDL error text. The pointer is only valid until the next error on this thread.

use std::ffi::{CStr, c_char};

pub fn sdl_error() -> String {
    // Safety: SDL_GetError returns a thread-local C string owned by SDL.
    let ptr = sdl3_sys::error::SDL_GetError();
    c_string(ptr)
}

pub fn c_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // Safety: `ptr` is a non-null C string owned by SDL for this call.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}
}

mod types {
// Public window values. This module does not own the swapchain.

/// Drawable size in pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClientSize {
    pub width: i32,
    pub height: i32,
}

/// Pixels per window unit. Host mouse positions are in window units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PixelDensity(pub f64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Focus {
    In,
    Out,
}

/// Address of a graphics-owned Vulkan object. Zero is null.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GraphicsPtr(pub usize);

impl GraphicsPtr {
    pub const NULL: Self = Self(0);

    pub const fn is_null(self) -> bool {
        self.0 == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowEvent {
    Input(crate::keyboard::HostEvent),
    PixelSizeChanged,
    Resized,
    Restored,
    DisplayChanged,
    Quit,
    CloseRequested,
}
}

mod hooks {
// Callbacks the presenter installs. Empty until then.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use super::types::Focus;

pub struct Presenter {
    pub dirty: fn(),
    pub focus: fn(Focus),
    pub closed: fn(),
    pub refresh: fn(f64),
}

impl Default for Presenter {
    fn default() -> Self {
        Self {
            dirty: noop,
            focus: noop_focus,
            closed: noop,
            refresh: noop_hz,
        }
    }
}

fn noop() {}
fn noop_focus(_: Focus) {}
fn noop_hz(_: f64) {}

pub fn set(presenter: Presenter) {
    *lock() = presenter;
}

pub fn dirty() {
    DIRTY.store(true, Ordering::SeqCst);
    (lock().dirty)();
}

pub fn take_dirty() -> bool {
    DIRTY.swap(false, Ordering::SeqCst)
}

pub fn focus(focus: Focus) {
    (lock().focus)(focus);
}

pub fn closed() {
    (lock().closed)();
}

pub fn refresh(hz: f64) {
    (lock().refresh)(hz);
}

/// The window thread calls this once around each event wait. Not a presented frame.
pub fn set_tick(tick: fn()) {
    *tick_slot() = tick;
}

pub fn tick() {
    (tick_slot())();
}

fn tick_slot() -> std::sync::MutexGuard<'static, fn()> {
    static TICK: OnceLock<Mutex<fn()>> = OnceLock::new();
    TICK.get_or_init(|| Mutex::new(noop))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

static DIRTY: AtomicBool = AtomicBool::new(false);

fn lock() -> std::sync::MutexGuard<'static, Presenter> {
    static HOOKS: OnceLock<Mutex<Presenter>> = OnceLock::new();
    HOOKS
        .get_or_init(|| Mutex::new(Presenter::default()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}
}
