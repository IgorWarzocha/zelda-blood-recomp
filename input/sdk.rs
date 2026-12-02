//! Guest SDK npad overrides. Host wrappers own CPU dispatch and serialize this state.
//! Layout and controller selection follow `runtime/ov_input.c`.

use memory::{AddressSpace, GuestAddr};

use crate::{Sampler, envset};

mod feedback;
mod operands;
mod sensors;
mod wire;

#[derive(Clone, Copy, Debug)]
pub enum Operation {
    Initialize,
    SupportedIds,
    SupportedStyles,
    StyleSet,
    FullKeyStates,
    HandheldStates,
    JoyDualStates,
    JoyLeftStates,
    JoyRightStates,
    HoldType,
    Disconnect,
    ControllerSupport,
    InitializeMouse,
    InitializeKeyboard,
    MouseStates,
    KeyboardState,
    InitializeTouch,
    TouchState,
    JoyAssignment,
    VibrationHandles,
    VibrationInitialize,
    VibrationSend,
    VibrationSendMany,
    VibrationActual,
    VibrationInfo,
    VibrationMounted,
    VibrationPermitted,
    VibrationPermit,
    SensorHandles,
    SensorStart,
    SensorStop,
    SensorStates,
    SensorState,
    SensorStatesPublic,
    SensorZeroDrift,
}

#[derive(Debug)]
pub enum Error {
    Memory(memory::Error),
    InvalidArgument(&'static str),
    Unsupported(&'static str),
}

impl From<memory::Error> for Error {
    fn from(error: memory::Error) -> Self {
        Self::Memory(error)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Memory(error) => write!(f, "{error}"),
            Self::InvalidArgument(reason) => f.write_str(reason),
            Self::Unsupported(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for Error {}

/// Result of the actual guest ID read and state publication, not a second
/// read of guest memory or a sample taken before the controller gates.
pub enum NpadPublication {
    IdReadFailed,
    Empty(u32),
    WriteFailed(u32),
    Published(u32, [u8; 40]),
}

pub struct Controller {
    enabled: bool,
    allowed: bool,
    styles: u32,
    sampling: i64,
    extra: Peripherals,
}

impl Default for Controller {
    fn default() -> Self {
        Self {
            enabled: false,
            allowed: true,
            styles: 1,
            sampling: 0,
            extra: Peripherals::default(),
        }
    }
}

impl Controller {
    /// Arguments are guest x0..x3. References are read through the owned mapping.
    pub fn call(
        &mut self,
        operation: Operation,
        args: [u64; 4],
        memory: &mut AddressSpace,
        publication: Option<&mut NpadPublication>,
    ) -> Result<u64, Error> {
        let handheld = envset::value("OPERATION_MODE") == "handheld";
        let id = if handheld { 0x20 } else { 0 };
        let style = if handheld { 2 } else { 1 };
        match operation {
            Operation::Initialize => self.enabled = true,
            Operation::SupportedStyles => self.styles = args[0] as u32,
            Operation::SupportedIds => {
                if args[1] > 10 {
                    return Err(Error::InvalidArgument("invalid npad id count"));
                }
                let mut ids = [0; 40];
                if args[1] != 0 {
                    memory.read(GuestAddr::new(args[0]), &mut ids[..args[1] as usize * 4])?;
                }
                self.allowed = ids[..args[1] as usize * 4]
                    .chunks_exact(4)
                    .any(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()) == id);
            }
            Operation::StyleSet => {
                let selected = read_id(memory, args[0])?;
                return Ok(if self.enabled && self.allowed && selected == id {
                    u64::from(self.styles & style)
                } else {
                    0
                });
            }
            Operation::FullKeyStates
            | Operation::HandheldStates
            | Operation::JoyDualStates
            | Operation::JoyLeftStates
            | Operation::JoyRightStates => {
                let selected = read_id(memory, args[2])?;
                if args[1] as i32 <= 0 {
                    if let Some(publication) = publication {
                        *publication = NpadPublication::Empty(selected);
                    }
                    return Ok(0);
                }
                let want = match operation {
                    Operation::FullKeyStates => 1,
                    Operation::HandheldStates => 2,
                    _ => 0,
                };
                let live = want != 0
                    && self.enabled
                    && self.allowed
                    && selected == id
                    && want == style
                    && self.styles & want != 0;
                let mut bytes = [0; 40];
                self.sampling = self.sampling.wrapping_add(1);
                bytes[..8].copy_from_slice(&self.sampling.to_le_bytes());
                if live {
                    let sample = Sampler::new().poll();
                    bytes[8..16].copy_from_slice(&sample.buttons.0.to_le_bytes());
                    for (offset, value) in [
                        (16, sample.left.x),
                        (20, sample.left.y),
                        (24, sample.right.x),
                        (28, sample.right.y),
                    ] {
                        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                    }
                    bytes[32..36].copy_from_slice(&1u32.to_le_bytes());
                }
                let result = memory.write(GuestAddr::new(args[0]), &bytes);
                if let Some(publication) = publication {
                    *publication = if result.is_ok() {
                        NpadPublication::Published(selected, bytes)
                    } else {
                        NpadPublication::WriteFailed(selected)
                    };
                }
                result?;
                return Ok(1);
            }
            Operation::HoldType => {
                if !(0..=1).contains(&(args[0] as i32)) {
                    return Err(Error::InvalidArgument("invalid npad hold type"));
                }
            }
            Operation::Disconnect => {
                if read_id(memory, args[0])? == id {
                    self.allowed = false;
                }
            }
            Operation::ControllerSupport => {
                if args[0] != 0 {
                    let mut bytes = [0; 8];
                    bytes[0] = 1;
                    bytes[4..].copy_from_slice(&id.to_le_bytes());
                    memory.write(GuestAddr::new(args[0]), &bytes)?;
                }
            }
            _ => return self.extra.call(operation, args, memory, &mut self.sampling),
        }
        Ok(0)
    }
}

fn read_id(memory: &AddressSpace, address: u64) -> Result<u32, Error> {
    let mut bytes = [0; 4];
    memory.read(GuestAddr::new(address), &mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

// Raw HID peripherals remain disconnected: host keyboard/mouse feed the npad.
#[derive(Default)]
struct Peripherals {
    mouse: bool,
    keyboard: bool,
    touch_sampling: i64,
    vibration: feedback::Vibration,
    sensors: sensors::Sensors,
}

impl Peripherals {
    fn call(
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
