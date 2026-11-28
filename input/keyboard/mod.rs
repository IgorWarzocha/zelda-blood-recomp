//! SDL keyboard, mouse, and cursor.
//!
//! The window thread delivers events. Any thread may read them. Esc, F8, and
//! focus are not key ids. F8 is the flight-recorder key.

mod event;
mod scancode;

use std::sync::{Mutex, OnceLock};

use crate::map::{KEY_COUNT, KeyId};
use crate::view;
use scancode::key_of;

pub use event::{CursorHold, HostEvent, MouseButton, MouseCounts, Scancode};

pub(crate) use event::host_event;
pub(crate) use scancode::{f11, set_video};

/// Held keys, relative mouse counts, and cursor capture for the game window.
pub struct KeyboardMouse;

impl KeyboardMouse {
    pub fn new() -> Self {
        drop(shared());
        Self
    }

    /// The game window exists. Window thread, or any thread once the window is up.
    pub fn attach_window(&mut self) {
        let focused = crate::view::focus().unwrap_or(false);
        shared().attach(focused);
    }

    pub fn handle(&mut self, event: &HostEvent) {
        shared().handle(event);
    }

    pub fn idle(&mut self) {
        shared().idle();
    }

    pub fn foreground(&self) -> bool {
        shared().focused
    }

    pub fn key_down(&self, key: KeyId) -> bool {
        key != KeyId::NONE && shared().held.get(key.index()).copied().unwrap_or(false)
    }

    pub fn escape_down(&self) -> bool {
        shared().escape
    }

    /// F1 opens the menu. It is not a [`KeyId`].
    pub fn f1_down(&self) -> bool {
        shared().f1
    }

    /// F10 cycles the performance overlay. It is not a [`KeyId`].
    pub fn f10_down(&self) -> bool {
        shared().f10
    }

    /// Last absolute pointer position in window pixels.
    pub fn pointer(&self) -> (f32, f32) {
        shared().pointer
    }

    pub fn captured(&self) -> bool {
        shared().captured
    }

    pub fn take_mouse_delta(&mut self) -> MouseCounts {
        std::mem::take(&mut shared().mouse)
    }

    pub fn cursor_update(&self) {
        let mut keys = shared();
        keys.pending = true;
        crate::window::wake();
    }

    pub fn menu_closed(&self) {
        let mut keys = shared();
        if matches!(keys.cursor, CursorHold::Released { from_escape: true }) {
            keys.cursor = CursorHold::FollowsFocus;
        }
        keys.pending = true;
        crate::window::wake();
    }

    pub fn cursor_suspend(&self, on: bool) {
        let mut keys = shared();
        keys.suspended = on;
        keys.pending = true;
        crate::window::wake();
    }

    pub fn cursor_released(&self) -> bool {
        matches!(shared().cursor, CursorHold::Released { .. })
    }

    pub fn flight_key(&self) -> bool {
        let keys = shared();
        keys.focused && keys.flight
    }

    pub fn key_char(&self, key: KeyId) -> Option<char> {
        scancode::key_char(key)
    }
}

pub(crate) fn snapshot_keys(out: &mut [bool; KEY_COUNT]) {
    *out = shared().held;
}

struct Keys {
    held: [bool; KEY_COUNT],
    escape: bool,
    flight: bool,
    f1: bool,
    f10: bool,
    pointer: (f32, f32),
    focused: bool,
    mouse: MouseCounts,
    rem_x: f32,
    rem_y: f32,
    captured: bool,
    cursor: CursorHold,
    suspended: bool,
    pending: bool,
    attached: bool,
    relative: Option<fn(bool) -> bool>,
}

impl Keys {
    fn new() -> Self {
        Self {
            held: [false; KEY_COUNT],
            escape: false,
            flight: false,
            f1: false,
            f10: false,
            pointer: (0.0, 0.0),
            focused: false,
            mouse: MouseCounts::default(),
            rem_x: 0.0,
            rem_y: 0.0,
            captured: false,
            cursor: CursorHold::FollowsFocus,
            suspended: false,
            pending: false,
            attached: false,
            relative: None,
        }
    }

    fn attach(&mut self, focused: bool) {
        self.attached = true;
        self.focused = focused;
        self.apply_cursor();
    }

    fn set_relative_fn(&mut self, set: fn(bool) -> bool) {
        self.relative = Some(set);
    }

    fn handle(&mut self, event: &HostEvent) {
        match *event {
            HostEvent::Key {
                scancode,
                down,
                repeat,
                ..
            } => self.key(scancode, down, repeat),
            HostEvent::MouseButton { button, down, x, y } => self.button(button, down, x, y),
            HostEvent::MouseMotion { x, y, xrel, yrel } => self.motion(x, y, xrel, yrel),
            HostEvent::FocusGained => {
                self.focused = true;
                view::set_focus(Some(true));
            }
            HostEvent::FocusLost => self.blur(),
        }
        self.apply_cursor();
    }

    fn idle(&mut self) {
        if self.pending {
            self.apply_cursor();
        }
    }

    fn apply_cursor(&mut self) {
        self.pending = false;
        if !self.attached {
            return;
        }
        let want = self.focused
            && matches!(self.cursor, CursorHold::FollowsFocus)
            && !self.suspended
            && crate::hold::cursor_allowed()
            && !view::minimized();
        if want == self.captured || !self.set_relative(want) {
            return;
        }
        self.mouse = MouseCounts::default();
        self.rem_x = 0.0;
        self.rem_y = 0.0;
        self.captured = want;
    }

    fn set_relative(&self, want: bool) -> bool {
        self.relative.map(|set| set(want)).unwrap_or(true)
    }

    fn key(&mut self, scancode: Scancode, down: bool, repeat: bool) {
        if scancode == scancode::escape() {
            self.escape = down;
            if down && !repeat && matches!(self.cursor, CursorHold::FollowsFocus) {
                self.cursor = CursorHold::Released { from_escape: true };
            }
        }
        if scancode == scancode::flight() {
            self.flight = down;
        }
        if scancode == scancode::f1() {
            self.f1 = down;
        }
        if scancode == scancode::f10() {
            self.f10 = down;
        }
        let key = key_of(scancode);
        if key != KeyId::NONE {
            self.held[key.index()] = down;
        }
    }

    fn button(&mut self, button: MouseButton, down: bool, x: f32, y: f32) {
        self.pointer = (x, y);
        if let Some(key) = mouse_key(button) {
            self.held[key.index()] = down;
        }
        if down && matches!(self.cursor, CursorHold::Released { .. }) {
            self.cursor = CursorHold::FollowsFocus;
        }
    }

    fn motion(&mut self, x: f32, y: f32, xrel: f32, yrel: f32) {
        self.pointer = (x, y);
        if !self.captured {
            return;
        }
        self.rem_x += xrel;
        self.rem_y += yrel;
        let dx = self.rem_x as i32;
        let dy = self.rem_y as i32;
        self.rem_x -= dx as f32;
        self.rem_y -= dy as f32;
        self.mouse.x = self.mouse.x.saturating_add(dx);
        self.mouse.y = self.mouse.y.saturating_add(dy);
    }

    fn blur(&mut self) {
        self.focused = false;
        self.cursor = CursorHold::FollowsFocus;
        self.held = [false; KEY_COUNT];
        self.escape = false;
        self.flight = false;
        self.f1 = false;
        self.f10 = false;
        view::set_focus(Some(false));
    }
}

fn mouse_key(button: MouseButton) -> Option<KeyId> {
    Some(match button.0 {
        1 => KeyId::MOUSE_L,
        3 => KeyId::MOUSE_R,
        2 => KeyId::MOUSE_M,
        4 => KeyId::MOUSE_X1,
        5 => KeyId::MOUSE_X2,
        _ => return None,
    })
}

fn shared() -> std::sync::MutexGuard<'static, Keys> {
    static KEYS: OnceLock<Mutex<Keys>> = OnceLock::new();
    KEYS.get_or_init(|| Mutex::new(Keys::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

pub(crate) fn install_relative(set: fn(bool) -> bool) {
    shared().set_relative_fn(set);
}
