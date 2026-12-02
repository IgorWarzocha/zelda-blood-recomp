//! Actual CPU operand shapes for the host wrapper before it takes SDK owners.
//! These describe accesses, never permissions or authority. Execution still
//! reads/writes the original AddressSpace and preserves all operation effects.

use super::{Controller, Operation, feedback, sensors, wire};
use memory::{AddressSpace, GuestAddr};

impl Operation {
    pub fn cpu_read_ranges(self, a: [u64; 4]) -> [(u64, u64); 2] {
        use Operation::*;
        let none = (0, 0);
        match self {
            SupportedIds if a[1] <= 10 => [(a[0], a[1] * 4), none],
            StyleSet | Disconnect | VibrationInitialize | SensorStart | SensorStop => {
                [(a[0], 4), none]
            }
            FullKeyStates | HandheldStates | JoyDualStates | JoyLeftStates | JoyRightStates => {
                [(a[2], 4), none]
            }
            VibrationSend => [(a[0], 4), (a[1], 16)],
            VibrationSendMany if a[2] as i32 > 0 && a[0] != 0 && a[1] != 0 => {
                let count = a[2] as i32 as u64;
                [(a[0], count * 4), (a[1], count * 16)]
            }
            VibrationActual | VibrationInfo | VibrationMounted => [(a[1], 4), none],
            VibrationHandles if feedback::handle_shape(a[3] as u32).is_some() => [(a[2], 4), none],
            SensorHandles => [(a[2], 4), none],
            SensorZeroDrift => [(a[0], 4), (a[1], 4)],
            SensorStates if a[2] as i32 > 0 => [(a[3], 4), none],
            SensorState => [(a[1], 4), none],
            SensorStatesPublic if a[1] as i32 > 0 => [(a[2], 4), none],
            _ => [none; 2],
        }
    }
}

impl Controller {
    /// Called after input admission under a short media/mapping loan. No
    /// mutation, wait or retained snapshot; only the original call executes.
    pub fn cpu_write_ranges(
        &self,
        op: Operation,
        a: [u64; 4],
        memory: &AddressSpace,
    ) -> [(u64, u64); 2] {
        use Operation::*;
        let none = (0, 0);
        let word = |address| wire::word(memory, address).ok();
        let first = match op {
            FullKeyStates | HandheldStates | JoyDualStates | JoyLeftStates | JoyRightStates
                if a[1] as i32 > 0 && word(a[2]).is_some() =>
            {
                (a[0], 40)
            }
            ControllerSupport if a[0] != 0 => (a[0], 8),
            MouseStates if self.extra.mouse && a[1] as i32 > 0 => (a[0], 40),
            KeyboardState if self.extra.keyboard => (a[0], 48),
            TouchState => (a[0], 0x38),
            VibrationActual if word(a[1]).is_some() => (a[0], 16),
            VibrationInfo if word(a[1]).is_some() => (a[0], 8),
            VibrationMounted if word(a[1]).is_some() => (a[0], 1),
            VibrationPermitted => (a[0], 1),
            VibrationHandles | SensorHandles => {
                let shape = if matches!(op, VibrationHandles) {
                    feedback::handle_shape(a[3] as u32)
                } else {
                    Some(sensors::handle_shape(a[3] as u32))
                };
                match (shape, word(a[2])) {
                    (Some((_, count)), Some(id))
                        if a[0] != 0 && a[1] as i32 > 0 && (id < 8 || id == 0x10 || id == 0x20) =>
                    {
                        (a[0], u64::from(count.min(a[1] as i32 as u32)) * 4)
                    }
                    _ => none,
                }
            }
            SensorStates => {
                let output = sensor_output(memory, a[1], a[2] as i32, a[3]);
                // The count scalar is reached only after fill succeeds, including
                // its max<=0 case. Capacity validation itself does not publish.
                return if a[2] as i32 <= 0 || output.1 != 0 {
                    [output, (a[0], 4)]
                } else {
                    [none; 2]
                };
            }
            SensorState => sensor_output(memory, a[0], 1, a[1]),
            SensorStatesPublic => sensor_output(memory, a[0], a[1] as i32, a[2]),
            _ => none,
        };
        [first, none]
    }
}

fn sensor_output(memory: &AddressSpace, output: u64, max: i32, handle: u64) -> (u64, u64) {
    if max <= 0 || wire::word(memory, handle).is_err() {
        return (0, 0);
    }
    let bytes = max as u64 * 96;
    if memory.writable(GuestAddr::new(output), bytes) {
        (output, bytes)
    } else {
        (0, 0)
    }
}
