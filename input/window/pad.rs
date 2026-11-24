//! The open gamepad. Every SDL call takes this lock.

use std::sync::{Mutex, OnceLock};

use super::pad_choose::Selection;
use super::pad_devices::Cached;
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
    /// Valve controller opened only for its gyroscope. Zero when `raw` is the
    /// sensor source, including when that pad has no sensors.
    pub motion: usize,
    /// Steam Input handle of `raw`. Zero for a physical pad.
    pub steam: u64,
    /// `raw` itself has a gyro and accelerometer.
    pub raw_sensors: bool,
    /// Button-pad choice across scans. The device cache sits beside it so a
    /// known instance is not opened again on the poll.
    pub(super) selection: Selection,
    pub(super) devices: Vec<Cached>,
    /// The missing-gyro note was already printed for this button pad.
    pub(super) motion_note: bool,
    pub joy: usize,
    pub rumble: bool,
    /// Pro Controller or Joy-Con. Its HD packet replaces the two-motor mapping.
    pub switch_pad: bool,
    /// Monotonic ms when the current HD packet should become neutral.
    /// Zero if none. `SDL_SendGamepadEffect` does not time out on its own.
    pub(super) hd_until_ms: u64,
    pub east_a: bool,
    pub labels: [PadFaceLabel; 4],
    pub mode: Mode,
    pub next_scan_ms: u64,
    pub sensor_id: u32,
    pub sensor_ok: bool,
    /// Sensors were enabled for `sensor_id` and have not been released.
    pub sensors_on: bool,
    /// Last gyro sample, as bits, so a frozen sensor compares equal.
    pub gyro_bits: [u32; 3],
    /// First time `gyro_bits` repeated. Zero means the run has not started.
    pub gyro_same_since_ns: u64,
    /// Earliest time the sensors may be released again.
    pub gyro_rearm_at_ns: u64,
}

impl Pad {
    pub fn new() -> Self {
        Self {
            raw: 0,
            motion: 0,
            steam: 0,
            raw_sensors: false,
            selection: Selection::new(),
            devices: Vec::new(),
            motion_note: false,
            joy: 0,
            rumble: false,
            switch_pad: false,
            hd_until_ms: 0,
            east_a: false,
            labels: [PadFaceLabel::None; 4],
            mode: Mode::Unstarted,
            next_scan_ms: 0,
            sensor_id: 0,
            sensor_ok: false,
            sensors_on: false,
            gyro_bits: [0; 3],
            gyro_same_since_ns: 0,
            gyro_rearm_at_ns: 0,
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
