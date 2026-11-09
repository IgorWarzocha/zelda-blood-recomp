//! `nn::nfp`. The host has no NFC reader.

use crate::{Error, ResultCode};

/// No NFC reader (`NFP_R_DEVICE_NOT_FOUND`).
pub const DEVICE_NOT_FOUND: ResultCode = ResultCode(0x8073);

pub struct Nfp {
    state: u32,
}

impl Nfp {
    pub fn install() -> Self {
        Self { state: 0 }
    }

    pub fn initialize(&mut self) -> ResultCode {
        self.state = 1;
        ResultCode::OK
    }

    pub fn finalize(&mut self) -> ResultCode {
        self.state = 0;
        ResultCode::OK
    }

    pub fn state(&self) -> u64 {
        u64::from(self.state)
    }

    /// Writes a zero count when the pointer is present, then reports no device.
    pub fn list_devices(&self, count: Option<&mut i32>) -> ResultCode {
        if let Some(count) = count {
            *count = 0;
        }
        DEVICE_NOT_FOUND
    }

    pub fn availability_event(&self, event: u64) -> Result<ResultCode, Error> {
        if event == 0 {
            return Err(Error::Fatal(
                "nn::nfp::AttachAvailabilityChangeEvent: null event",
            ));
        }
        Ok(ResultCode::OK)
    }

    pub fn device_state(&self) -> u64 {
        0
    }

    pub fn no_device(&self) -> ResultCode {
        DEVICE_NOT_FOUND
    }
}
