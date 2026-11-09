//! Mouse, keyboard, touch, and six-axis replies. No live motion is connected.

use crate::Error;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseState {
    pub sampling: i64,
    pub x: i32,
    pub y: i32,
    pub dx: i32,
    pub dy: i32,
    pub wx: i32,
    pub wy: i32,
    pub buttons: u32,
    pub attributes: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyboardState {
    pub sampling: i64,
    pub modifiers: u32,
    pub attributes: u32,
    pub keys: [u64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionState {
    pub delta_ns: i64,
    pub sampling: i64,
    pub acc: [f32; 3],
    pub gyro: [f32; 3],
    pub angle: [f32; 3],
    pub dir: [f32; 9],
    pub attributes: u32,
    pub reserved: u32,
}

const _: () = {
    assert!(std::mem::size_of::<MouseState>() == 40);
    assert!(std::mem::size_of::<KeyboardState>() == 48);
    assert!(std::mem::size_of::<MotionState>() == 0x60);
};

pub const TOUCH_BYTES: usize = 0x38;

fn rest() -> MotionState {
    MotionState {
        delta_ns: 0,
        sampling: 0,
        acc: [0.0, 0.0, -1.0],
        gyro: [0.0; 3],
        angle: [0.0; 3],
        dir: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        attributes: 0,
        reserved: 0,
    }
}

pub struct Sensors {
    handheld: bool,
    sample: i64,
    mouse_ready: bool,
    keyboard_ready: bool,
    touch: i64,
    six_running: bool,
    motion_enabled: bool,
    motion_available: bool,
}

impl Sensors {
    pub fn install(handheld: bool) -> Self {
        Self {
            handheld,
            sample: 0,
            mouse_ready: false,
            keyboard_ready: false,
            touch: 0,
            six_running: false,
            motion_enabled: true,
            motion_available: false,
        }
    }

    pub fn set_motion(&mut self, enabled: bool, available: bool) {
        self.motion_enabled = enabled;
        self.motion_available = available;
    }

    pub fn initialize_mouse(&mut self) {
        self.mouse_ready = true;
    }
    pub fn initialize_keyboard(&mut self) {
        self.keyboard_ready = true;
    }

    pub fn mouse_states(&mut self, max: i32) -> Result<(u64, MouseState), Error> {
        if max <= 0 {
            return Ok((0, MouseState::default()));
        }
        if !self.mouse_ready {
            return Err(Error::Fatal(
                "nn::hid::GetMouseStates before InitializeMouse",
            ));
        }
        self.sample += 1;
        Ok((
            1,
            MouseState {
                sampling: self.sample,
                ..MouseState::default()
            },
        ))
    }

    pub fn keyboard_state(&mut self) -> Result<KeyboardState, Error> {
        if !self.keyboard_ready {
            return Err(Error::Fatal(
                "nn::hid::GetKeyboardState before InitializeKeyboard",
            ));
        }
        self.sample += 1;
        Ok(KeyboardState {
            sampling: self.sample,
            ..KeyboardState::default()
        })
    }

    pub fn touch_state(&mut self) -> [u8; TOUCH_BYTES] {
        self.touch += 1;
        let mut out = [0u8; TOUCH_BYTES];
        out[..8].copy_from_slice(&self.touch.to_le_bytes());
        out
    }

    pub fn six_axis_handles(&self, max: i32, id: u32, style: u32) -> Result<Vec<u32>, Error> {
        if max <= 0 || id >= 8 && id != 0x10 && id != 0x20 {
            return Err(Error::Fatal(
                "nn::hid::GetSixAxisSensorHandles: invalid arguments",
            ));
        }
        let (base, mut count) = six_base(style);
        if count > max as u32 {
            count = max as u32;
        }
        Ok((0..count).map(|k| (base | id << 8) + (k << 16)).collect())
    }

    pub fn zero_drift(&self, handle: u32, mode: Option<u32>) -> Result<(), Error> {
        let Some(mode) = mode else {
            return Err(Error::Fatal("hid: invalid gyroscope zero-drift mode"));
        };
        if mode > 2 {
            return Err(Error::Fatal("hid: invalid gyroscope zero-drift mode"));
        }
        if self.ours(handle) && self.motion_enabled && self.motion_available {
            return Err(Error::Fatal(
                "hid: gyroscope zero-drift tuning for a motion-capable controller is not implemented",
            ));
        }
        Ok(())
    }

    pub fn start_six_axis(&mut self, handle: u32) {
        if self.ours(handle) {
            self.six_running = true;
        }
    }

    pub fn stop_six_axis(&mut self, handle: u32) {
        if self.ours(handle) {
            self.six_running = false;
        }
    }

    /// Fills `max` states. At rest when the sensor is not producing samples.
    pub fn six_states(&self, max: i32, handle: u32) -> Result<Vec<MotionState>, Error> {
        if max <= 0 {
            return Ok(Vec::new());
        }
        // No motion samples are stored, so a running sensor still reads at rest.
        let _running = self.six_running && self.ours(handle) && self.motion_enabled;
        Ok(vec![rest(); max as usize])
    }

    fn ours(&self, handle: u32) -> bool {
        let style = if self.handheld { 4 } else { 3 };
        let id = if self.handheld { 0x20 } else { 0 };
        (handle & 0xff) == style && (handle >> 8 & 0xff) == id && (handle >> 16 & 0xff) == 2
    }
}

fn six_base(style: u32) -> (u32, u32) {
    if style & 1 != 0 {
        (0x20003, 1)
    } else if style & 2 != 0 {
        (0x20004, 1)
    } else if style & 4 != 0 {
        (0x5, 2)
    } else if style & 8 != 0 {
        (0x6, 1)
    } else if style & 0x10 != 0 {
        (0x10007, 1)
    } else if style & 0x20 != 0 {
        (0x20003, 1)
    } else if style & 0xe80 != 0 {
        (0, 0)
    } else if style & 0x100 != 0 {
        (0x20004, 1)
    } else if style & 0x6000_0040 == 0x40 {
        (0x20003, 1)
    } else {
        (0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_pointer_devices_and_rest_motion() {
        let mut sensors = Sensors::install(false);
        assert!(sensors.mouse_states(1).is_err());
        sensors.initialize_mouse();
        let (count, mouse) = sensors.mouse_states(1).unwrap();
        assert_eq!(count, 1);
        assert_eq!(mouse.buttons, 0);
        assert!(sensors.keyboard_state().is_err());
        sensors.initialize_keyboard();
        assert_eq!(sensors.keyboard_state().unwrap().keys, [0; 4]);
        let touch = sensors.touch_state();
        assert_eq!(i64::from_le_bytes(touch[..8].try_into().unwrap()), 1);
        assert_eq!(&touch[8..12], &[0; 4]);
        let states = sensors.six_states(2, 0).unwrap();
        assert_eq!(states[0].acc, [0.0, 0.0, -1.0]);
        assert_eq!(states[0].dir[0], 1.0);
        sensors.set_motion(true, true);
        assert!(sensors.zero_drift(0x20003, Some(0)).is_err());
        sensors.set_motion(true, false);
        assert!(sensors.zero_drift(0x20003, Some(0)).is_ok());
    }
}
