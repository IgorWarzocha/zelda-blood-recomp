//! Input host overrides from `runtime/ov_input.c`.

mod npad;
mod sensor;
mod vibration;

pub use npad::{
    ATTR_CONNECTED, Axes, ControllerSupportResult, HANDHELD_PAD_ID, Npad, NpadState,
    STYLE_FULL_KEY, STYLE_HANDHELD,
};
pub use sensor::{KeyboardState, MotionState, MouseState, Sensors, TOUCH_BYTES};
pub use vibration::{Vibration, VibrationInfo, VibrationValue, rumble_motor};

pub const SOURCES: &[&str] = &["runtime/ov_input.c"];

/// One controller. Docked is full-key id 0. Handheld is id 0x20.
pub struct Hid {
    pub npad: Npad,
    pub vibration: Vibration,
    pub sensors: Sensors,
}

impl Hid {
    pub fn install(handheld: bool) -> Self {
        Self {
            npad: Npad::install(handheld),
            vibration: Vibration::install(handheld),
            sensors: Sensors::install(handheld),
        }
    }
}
