//! Guest SDK npad overrides. Host wrappers own CPU dispatch and serialize this state.
//! Layout and controller selection follow `runtime/ov_input.c`.

use memory::{AddressSpace, GuestAddr};

use crate::{Sampler, envset};

mod extra;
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
    JoyStates,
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

pub struct Controller {
    enabled: bool,
    allowed: bool,
    styles: u32,
    sampling: i64,
    extra: extra::State,
}

impl Default for Controller {
    fn default() -> Self {
        Self {
            enabled: false,
            allowed: true,
            styles: 1,
            sampling: 0,
            extra: extra::State::default(),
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
            Operation::FullKeyStates | Operation::HandheldStates | Operation::JoyStates => {
                let selected = read_id(memory, args[2])?;
                if args[1] as i32 <= 0 {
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
                memory.write(GuestAddr::new(args[0]), &bytes)?;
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
