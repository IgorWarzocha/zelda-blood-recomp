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
            return Err(Error::Fatal("nn::nfp::AttachAvailabilityChangeEvent: null event"));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_and_mount_report_no_reader() {
        let mut nfp = Nfp::install();
        assert_eq!(nfp.state(), 0);
        nfp.initialize();
        assert_eq!(nfp.state(), 1);
        let mut count = 4;
        assert_eq!(nfp.list_devices(Some(&mut count)), DEVICE_NOT_FOUND);
        assert_eq!(count, 0);
        assert_eq!(nfp.no_device(), DEVICE_NOT_FOUND);
        assert_eq!(nfp.device_state(), 0);
        assert!(nfp.availability_event(0).is_err());
        assert!(nfp.availability_event(0x10).is_ok());
    }
}
