//! Linux host platform.
//!
//! The runtime calls this crate instead of the operating system. Ownership
//! follows `runtime/platform/platform.h`, with the Linux bodies in `linux.c`
//! and the lock-built helpers in `common.c`.
//!
//! x86 floating-point control and the C atomic macros are not part of this
//! crate. Callers use `std::sync::atomic` when they need a full barrier.

#![forbid(unsafe_code)]

pub mod fs;
pub mod host;
pub mod memory;
pub mod sync;
pub mod thread;
pub mod time;

/// Default thread stack, reserved up front. The same size on every host.
pub const STACK_DEFAULT: usize = 16 << 20;

/// `plat_wait_ns` may wake this late on Linux, and never early.
pub const WAIT_LATE_NS: u64 = 60_000;

/// Path buffers used by the runtime.
pub const PATH_MAX: usize = 1024;

/// Suffix of programs this host starts. Linux executables have none.
pub const EXE_SUFFIX: &str = "";

/// Reservations are placed at fixed addresses below this limit.
pub const ADDRESS_SPACE_END: u64 = 1 << 39;

/// Virtual-memory operations use this page size.
pub const PAGE_SIZE: u64 = 4096;

pub type Result<T> = std::result::Result<T, Error>;

/// Failure from a platform call. The scaffold has no operating-system path yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The call is declared and does not touch the host.
    Unimplemented,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unimplemented => write!(f, "linux platform call is not implemented"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn pending<T>() -> Result<T> {
    Err(Error::Unimplemented)
}

/// Virtual address. Guest addresses currently equal host addresses.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Address(u64);

impl Address {
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Logical processors in the first 64. Bit `n` is processor `n`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct CpuMask(u64);

impl CpuMask {
    pub const EMPTY: Self = Self(0);

    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}
