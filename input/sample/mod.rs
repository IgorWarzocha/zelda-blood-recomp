//! Merged Switch pad: gamepad, bindings, mouse camera, block, and menu.

mod capture;
mod merge;
mod motion;
mod rumble;
mod state;

use crate::clock;
use crate::hold;
use crate::keyboard::KeyboardMouse;
use crate::map::{InputMap, KeyId, NpadButtons, PadFaceLabel, PadId, PadLayout, Stick};

/// Gamepad, bind refresh, and the two input gates.
pub struct Sampler;

impl Sampler {
    pub fn new() -> Self {
        Self
    }

    pub fn poll(&mut self) -> NpadSample {
        merge::poll(true)
    }

    pub fn poll_ui(&mut self) -> NpadSample {
        merge::poll(false)
    }

    pub fn set_present_clock(&self, frames: u64, ticks: u64, world_us: i64) {
        clock::set(frames, ticks, world_us);
    }

    /// Refresh mouse sampling after a physical present without inventing game
    /// ticks or a world-clock start from the host's wall clock.
    pub fn set_present_frame(&self, frames: u64) {
        clock::set_frame(frames);
    }

    pub fn block(&mut self, on: bool) {
        hold::set_text(if on { 1 } else { 2 });
        KeyboardMouse.cursor_update();
    }

    pub fn menu(&mut self, open: bool) {
        hold::set_menu(if open { 1 } else { 2 });
        if open {
            KeyboardMouse.cursor_update();
        } else {
            KeyboardMouse.menu_closed();
        }
    }

    pub fn take_menu_edge(&mut self) -> bool {
        merge::edges().0
    }

    pub fn take_overlay_edge(&mut self) -> bool {
        merge::edges().1
    }

    pub fn pad_read(&mut self) -> Option<PadRead> {
        let sample = self.poll_ui();
        state::lock().layout.map(|_| PadRead {
            buttons: sample.buttons,
            left: sample.left,
        })
    }

    pub fn pad_layout(&self) -> Option<PadLayout> {
        state::lock().layout
    }

    pub fn pad_label(&self, pad: crate::map::PadId) -> PadFaceLabel {
        crate::window::pad::label(pad)
    }

    pub fn snapshot(&mut self) -> InputMap {
        let mut state = state::lock();
        state.refresh_binds();
        state.map
    }

    pub fn capture(&mut self, reset: bool) -> Capture {
        capture::capture(reset)
    }

    pub fn rumble(&mut self, rumble: Rumble) -> bool {
        rumble::play(rumble.low, rumble.high, rumble.duration_ms)
    }

    pub fn rumble_hd(&mut self, sides: [[f32; 4]; 2], duration_ms: u32) -> bool {
        rumble::play_hd(sides, duration_ms)
    }

    pub fn rumble_triggers_enabled(&self) -> bool {
        rumble::triggers_enabled()
    }

    pub fn start_motion(&mut self) {
        motion::start();
    }

    pub fn motion_enabled(&self) -> bool {
        motion::enabled()
    }

    pub fn motion_available(&self) -> bool {
        motion::available()
    }

    pub fn cursor_allowed(&self) -> bool {
        hold::cursor_allowed()
    }
}

pub fn rumble_motor(amplitude: f32, curve: f32, strength: f32) -> u16 {
    rumble::motor(amplitude, curve, strength)
}

impl From<i32> for SampleGate {
    fn from(state: i32) -> Self {
        match state {
            1 => Self::Blocked,
            2 => Self::AwaitRelease,
            _ => Self::Live,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NpadSample {
    pub buttons: NpadButtons,
    pub left: Stick,
    pub right: Stick,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PadRead {
    pub buttons: NpadButtons,
    pub left: Stick,
}

/// `Live` passes input through. `Blocked` is text entry or the menu.
/// `AwaitRelease` ends on the first poll with nothing held.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SampleGate {
    Live,
    Blocked,
    AwaitRelease,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capture {
    None,
    Key(KeyId),
    Pad(PadId),
    Cancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rumble {
    pub low: u16,
    pub high: u16,
    pub duration_ms: u32,
}
