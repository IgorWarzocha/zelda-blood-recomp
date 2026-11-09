//! The open gamepad. Every SDL call takes this lock.

use std::sync::{Mutex, OnceLock};

use crate::map::{PAD_COUNT, PadFaceLabel, PadId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Unstarted,
    Disabled,
    Keyboard,
    Gamepad,
}

pub struct Physical {
    pub down: [bool; PAD_COUNT],
    pub left: (i32, i32),
    pub right: (i32, i32),
    pub east_a: bool,
}

pub struct Pad {
    pub raw: usize,
    pub joy: usize,
    pub rumble: bool,
    pub east_a: bool,
    pub labels: [PadFaceLabel; 4],
    pub mode: Mode,
    pub next_scan_ms: u64,
    pub sensor_id: u32,
    pub sensor_ok: bool,
}

impl Pad {
    pub fn new() -> Self {
        Self {
            raw: 0,
            joy: 0,
            rumble: false,
            east_a: false,
            labels: [PadFaceLabel::None; 4],
            mode: Mode::Unstarted,
            next_scan_ms: 0,
            sensor_id: 0,
            sensor_ok: false,
        }
    }
}

pub fn lock() -> std::sync::MutexGuard<'static, Pad> {
    static PAD: OnceLock<Mutex<Pad>> = OnceLock::new();
    PAD.get_or_init(|| Mutex::new(Pad::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

pub fn label(pad: PadId) -> PadFaceLabel {
    if !pad.is_face() {
        return PadFaceLabel::None;
    }
    lock().labels[pad.index() - PadId::SOUTH.index()]
}

pub fn connected() -> bool {
    let pad = lock();
    pad.mode == Mode::Gamepad && pad.raw != 0
}
