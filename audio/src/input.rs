//! Switch 2 input streams. Discovery never opens a recording device.
mod device;
mod ring;
mod runtime;
mod state;

pub use device::{DEFAULT_DEVICE, Device, devices, resolve, virtual_id};
pub use runtime::Capture;
pub use state::Parameters;

pub const MAX_INPUTS: usize = 16;
pub const READ_OFFSET: u64 = 0x44;
pub const WRITE_OFFSET: u64 = 0x1004;
pub const PAYLOAD_OFFSET: u64 = 0x1040;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResultCode(u32);
impl ResultCode {
    pub const fn new(detail: u32) -> Self {
        Self(153 | (detail << 9))
    }
    pub const BAD_ARGUMENT: Self = Self::new(900);
    pub const FAILED: Self = Self::new(2);
    pub const UNSUPPORTED: Self = Self::new(513);
    pub const NOT_FOUND: Self = Self::new(1);
    pub const BUFFER_TOO_SMALL: Self = Self::new(4);
    pub const OUT_OF_RESOURCE: Self = Self::new(5);
    pub const INVALID_MEMORY: Self = Self::new(42);
    pub const fn value(self) -> u32 {
        self.0
    }
}
pub type Result<T> = std::result::Result<T, ResultCode>;
