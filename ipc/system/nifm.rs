//! Offline NIFM. No connection and no proxy are provided.

use crate::{Error, ResultCode};

pub const PROXY_BYTES: usize = 0xaa;

pub struct Nifm;

impl Nifm {
    pub fn install() -> Self {
        Self
    }

    pub fn initialize(&self) -> ResultCode {
        ResultCode::OK
    }

    /// Availability, submit, cancel, and error-result queries are all false.
    pub fn offline(&self) -> u64 {
        0
    }

    pub fn proxy_setting(&self, out: Option<&mut [u8; PROXY_BYTES]>) -> Result<ResultCode, Error> {
        let Some(out) = out else {
            return Err(Error::Fatal("nifm: GetCurrentProxySetting requires an output"));
        };
        out.fill(0);
        Ok(ResultCode::OK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_is_disabled_and_queries_are_false() {
        let nifm = Nifm::install();
        assert_eq!(nifm.initialize(), ResultCode::OK);
        assert_eq!(nifm.offline(), 0);
        let mut proxy = [0xABu8; PROXY_BYTES];
        assert_eq!(nifm.proxy_setting(Some(&mut proxy)).unwrap(), ResultCode::OK);
        assert_eq!(proxy, [0; PROXY_BYTES]);
        assert!(nifm.proxy_setting(None).is_err());
    }
}
