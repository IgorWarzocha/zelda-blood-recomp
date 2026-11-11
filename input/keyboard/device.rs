//! Held keys, mouse counts, and focus. The window thread writes; any thread reads.

use std::sync::{Mutex, OnceLock};

use super::event::{CursorHold, HostEvent, MouseButton, MouseCounts};
use super::scancode::{self, key_of};
use crate::map::{KEY_COUNT, KeyId};
use crate::view;

pub struct Keys {
    pub(in crate::keyboard) held: [bool; KEY_COUNT],
    pub escape: bool,
    pub flight: bool,
    pub f1: bool,
    pub f10: bool,
    pub pointer: (f32, f32),
    pub focused: bool,
    pub mouse: MouseCounts,
    pub rem_x: f32,
    pub rem_y: f32,
    pub captured: bool,
    pub cursor: CursorHold,
    pub suspended: bool,
    pub pending: bool,
    pub attached: bool,
    relative: Option<fn(bool) -> bool>,
}

impl Keys {
    pub fn new() -> Self {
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

    pub fn attach(&mut self, focused: bool) {
        self.attached = true;
        self.focused = focused;
        self.apply_cursor();
    }

    pub fn set_relative_fn(&mut self, set: fn(bool) -> bool) {
        self.relative = Some(set);
    }

    pub fn handle(&mut self, event: &HostEvent) {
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

    pub fn idle(&mut self) {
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

    pub fn set_relative(&self, want: bool) -> bool {
        self.relative.map(|set| set(want)).unwrap_or(true)
    }

    fn key(&mut self, scancode: super::event::Scancode, down: bool, repeat: bool) {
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

pub fn shared() -> std::sync::MutexGuard<'static, Keys> {
    static KEYS: OnceLock<Mutex<Keys>> = OnceLock::new();
    KEYS.get_or_init(|| Mutex::new(Keys::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

pub fn install_relative(set: fn(bool) -> bool) {
    shared().set_relative_fn(set);
}
