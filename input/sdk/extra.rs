//! Raw HID peripherals remain disconnected: host keyboard/mouse feed the npad.

use super::{Error, Operation, feedback, sensors, wire};
use memory::AddressSpace;

#[derive(Default)]
pub(super) struct State {
    pub(super) mouse: bool,
    pub(super) keyboard: bool,
    touch_sampling: i64,
    vibration: feedback::Vibration,
    sensors: sensors::Sensors,
}

impl State {
    pub(super) fn call(
        &mut self,
        op: Operation,
        a: [u64; 4],
        memory: &mut AddressSpace,
        sampling: &mut i64,
    ) -> Result<u64, Error> {
        match op {
            Operation::InitializeMouse => self.mouse = true,
            Operation::InitializeKeyboard => self.keyboard = true,
            Operation::MouseStates => {
                if a[1] as i32 <= 0 {
                    return Ok(0);
                }
                if !self.mouse {
                    return Err(Error::InvalidArgument(
                        "hid: GetMouseStates before InitializeMouse",
                    ));
                }
                let mut bytes = [0; 40];
                *sampling = sampling.wrapping_add(1);
                bytes[..8].copy_from_slice(&sampling.to_le_bytes());
                wire::write(memory, a[0], &bytes)?;
                return Ok(1);
            }
            Operation::KeyboardState => {
                if !self.keyboard {
                    return Err(Error::InvalidArgument(
                        "hid: GetKeyboardState before InitializeKeyboard",
                    ));
                }
                let mut bytes = [0; 48];
                *sampling = sampling.wrapping_add(1);
                bytes[..8].copy_from_slice(&sampling.to_le_bytes());
                wire::write(memory, a[0], &bytes)?;
            }
            Operation::InitializeTouch => {} // No host touchscreen is exposed to the guest.
            Operation::TouchState => {
                self.touch_sampling = self.touch_sampling.wrapping_add(1);
                let mut bytes = [0; 0x38];
                bytes[..8].copy_from_slice(&self.touch_sampling.to_le_bytes());
                wire::write(memory, a[0], &bytes)?;
            }
            // The connected logical pad is a full controller, never split Joy-Cons.
            Operation::JoyAssignment => {}
            Operation::VibrationHandles
            | Operation::VibrationInitialize
            | Operation::VibrationSend
            | Operation::VibrationSendMany
            | Operation::VibrationActual
            | Operation::VibrationInfo
            | Operation::VibrationMounted
            | Operation::VibrationPermitted
            | Operation::VibrationPermit => {
                return self.vibration.call(op, a, memory);
            }
            Operation::SensorHandles
            | Operation::SensorStart
            | Operation::SensorStop
            | Operation::SensorStates
            | Operation::SensorState
            | Operation::SensorStatesPublic
            | Operation::SensorZeroDrift => {
                return self.sensors.call(op, a, memory);
            }
            _ => return Err(Error::Unsupported("hid: operation not routed")),
        }
        Ok(0)
    }
}
