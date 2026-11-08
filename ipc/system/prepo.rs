//! Play reports stay local. The `prepo:u` IPC command is the offline failure.

use crate::{Error, ResultCode};

/// `prepo:u` command 10500, `NetworkUnavailable` (module 129, description 105).
pub const NETWORK_UNAVAILABLE: ResultCode = ResultCode(0xD281);

/// `PlayReport::Save` answers success and does not transmit the report.
pub fn save() -> ResultCode {
    ResultCode::OK
}

pub fn immediate_transmission() -> ResultCode {
    ResultCode::OK
}

/// IPC handler from `ipc.c`. Unknown commands stop, as `ipc_unimplemented` does.
pub fn command(command: u32) -> Result<ResultCode, Error> {
    match command {
        10500 => Ok(NETWORK_UNAVAILABLE),
        _ => Err(Error::Fatal("ipc: prepo:u command is not implemented")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_succeeds_and_the_service_command_does_not() {
        assert_eq!(save(), ResultCode::OK);
        assert_eq!(command(10500).unwrap(), NETWORK_UNAVAILABLE);
        assert_eq!(NETWORK_UNAVAILABLE.module(), 129);
        assert_eq!(NETWORK_UNAVAILABLE.description(), 105);
        assert!(command(1).is_err());
    }
}
