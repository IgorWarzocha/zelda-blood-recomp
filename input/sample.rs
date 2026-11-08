//! Merged Switch pad: gamepad, bindings, mouse camera, block, and menu.
//!
//! The C poll also applies the timed input script and the flight recording behind the
//! same lock. Those stay inside [`Sampler::poll`] until they have their own owner.
//! Callable from any thread. Text entry and the menu each have their own [`SampleGate`].
#![allow(dead_code, unused_variables)]

use super::map::{InputMap, KeyId, NpadButtons, PadFaceLabel, PadId, PadLayout, Stick};

/// One poll of the guest pad, including derived stick-direction bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NpadSample {
    pub buttons: NpadButtons,
    pub left: Stick,
    pub right: Stick,
}

/// Gamepad-only read for the menu. `None` when no gamepad is connected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PadRead {
    pub buttons: NpadButtons,
    pub left: Stick,
}

/// `0` live, `1` held open, `2` waiting until every button and stick direction is up.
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

/// Low (heavy, left) and high (light, right) motors, `0..=65535`, for `duration_ms`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rumble {
    pub low: u16,
    pub high: u16,
    pub duration_ms: u32,
}

/// Gamepad, bind refresh, and the two input gates. The window thread does not own this.
pub struct Sampler {
    game: SampleGate,
    menu: SampleGate,
}

impl Sampler {
    pub fn new() -> Self {
        super::pending("sample")
    }

    /// What the game reads. Neutral while text entry or the menu blocks input.
    pub fn poll(&mut self) -> NpadSample {
        super::pending("sample")
    }

    /// What the text entry reads. Never blocked.
    pub fn poll_ui(&mut self) -> NpadSample {
        super::pending("sample")
    }

    /// Text entry opened (`true`) or closed (`false`, then [`SampleGate::AwaitRelease`]).
    pub fn block(&mut self, on: bool) {
        super::pending("sample")
    }

    /// In-game menu, independent of [`Self::block`].
    pub fn menu(&mut self, open: bool) {
        super::pending("sample")
    }

    pub fn pad_read(&mut self) -> Option<PadRead> {
        super::pending("sample")
    }

    /// Layout in effect, or `None` without a gamepad.
    pub fn pad_layout(&self) -> Option<PadLayout> {
        super::pending("sample")
    }

    pub fn pad_label(&self, pad: PadId) -> PadFaceLabel {
        super::pending("sample")
    }

    /// Copy of the binding tables after a bind refresh.
    pub fn snapshot(&mut self) -> InputMap {
        super::pending("sample")
    }

    /// `reset` takes what is held now as the baseline and returns [`Capture::None`].
    /// Keys count only while the game window is in front.
    pub fn capture(&mut self, reset: bool) -> Capture {
        super::pending("sample")
    }

    /// `true` when a gamepad with rumble accepted it.
    /// `TOTK_RUMBLE_TRIGGERS` also drives impulse triggers from the high motor.
    pub fn rumble(&mut self, rumble: Rumble) -> bool {
        super::pending("sample")
    }

    pub fn rumble_triggers_enabled(&self) -> bool {
        super::pending("sample")
    }

    /// Starts the sensor thread once. With motion off, that thread feeds nothing.
    pub fn start_motion(&mut self) {
        super::pending("sample")
    }

    pub fn motion_enabled(&self) -> bool {
        super::pending("sample")
    }

    /// The connected controller has both a gyro and an accelerometer.
    pub fn motion_available(&self) -> bool {
        super::pending("sample")
    }

    /// No text entry or menu, mouse camera on, and input not disabled.
    pub fn cursor_allowed(&self) -> bool {
        super::pending("sample")
    }
}

/// `pow(amplitude, curve) * strength`, saturated to `0..=65535`. Pure.
pub fn rumble_motor(amplitude: f32, curve: f32, strength: f32) -> u16 {
    super::pending("sample")
}
