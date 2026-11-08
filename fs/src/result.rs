//! Guest `nn::fs` results and host failures that the guest runtime would abort on.

use std::fmt;
use std::io;

/// Guest `nn::fs` result. Zero is success. Unknown codes stay intact.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FsResult(u32);

impl FsResult {
    pub const SUCCESS: Self = Self(0);
    pub const PATH_NOT_FOUND: Self = Self(0x202);
    pub const ALREADY_EXISTS: Self = Self(0x402);
    pub const NOT_EMPTY: Self = Self(0x1002);
    /// RomFS open with any mode other than read.
    pub const UNSUPPORTED_OPEN: Self = Self(0x6402);
    /// RomFS rejected a handle, offset, or argument.
    pub const INVALID: Self = Self(0xe402);
    pub const TARGET_NOT_FOUND: Self = Self(0x7d402);
    pub const INVALID_ARGUMENT: Self = Self(0x2ee202);
    pub const INVALID_PATH: Self = Self(0x2ee602);
    pub const OPEN_MODE: Self = Self(0x307402);
    pub const APPEND_REQUIRED: Self = Self(0x2f5e02);

    pub const fn from_code(code: u32) -> Self {
        Self(code)
    }

    pub const fn code(self) -> u32 {
        self.0
    }

    pub const fn is_success(self) -> bool {
        self.0 == 0
    }
}

/// Why a host operation stopped outside the guest result codes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostFault {
    NoProfile,
    NoAccount,
    Storage,
    MountTableFull,
    HandleTableFull,
    Romfs,
    OverlayChanged,
    SaveJournal,
}

impl fmt::Display for HostFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HostFault::NoProfile => "profile directory is not set",
            HostFault::NoAccount => "local account is not set",
            HostFault::Storage => "profile storage could not be prepared",
            HostFault::MountTableFull => "mount table is full",
            HostFault::HandleTableFull => "handle table is full",
            HostFault::Romfs => "RomFS image is not loaded",
            HostFault::OverlayChanged => "RomFS overlay changed after the load check",
            HostFault::SaveJournal => "save journal could not be updated",
        })
    }
}

/// Failure of one `nn::fs` call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallError {
    Guest(FsResult),
    Host(HostFault),
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallError::Guest(result) => write!(f, "nn::fs {:#x}", result.code()),
            CallError::Host(fault) => write!(f, "host filesystem {fault}"),
        }
    }
}

impl std::error::Error for CallError {}

pub(crate) fn map_io(err: io::Error) -> CallError {
    let guest = match err.raw_os_error() {
        Some(2) => FsResult::PATH_NOT_FOUND,
        Some(17) => FsResult::ALREADY_EXISTS,
        Some(39) => FsResult::NOT_EMPTY,
        _ => match err.kind() {
            io::ErrorKind::NotFound => FsResult::PATH_NOT_FOUND,
            io::ErrorKind::AlreadyExists => FsResult::ALREADY_EXISTS,
            _ => FsResult::INVALID_ARGUMENT,
        },
    };
    CallError::Guest(guest)
}

pub(crate) fn guest(result: FsResult) -> CallError {
    CallError::Guest(result)
}
