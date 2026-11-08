//! Callbacks the presenter installs. Empty until then.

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
