//! Linux host platform.
//!
//! The runtime calls this crate instead of the operating system. Ownership
//! follows `runtime/platform/platform.h`. Threads, time, memory, and files
//! follow `runtime/platform/linux.c`. Exclusive host locks are
//! `parking_lot::Mutex`. One-time host initialisation is `std::sync::Once`.
//!
//! x86 floating-point control and the C atomic macros are not part of this
//! crate. Callers use `std::sync::atomic` when they need a full barrier.
//! The fiber switch keeps the same registers the C switch keeps, in
//! `thread`.

mod os;

pub mod fast_hash;
pub mod frame_trace;
pub mod host;
pub mod memory;
pub mod sync;
pub mod thread;
pub mod time;

/// Diagnostic replay must consume prepared game shader products, never build them.
pub fn replay_cache_only() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("ZELDA_REPLAY_CACHE_ONLY").is_some_and(|v| v == "1"))
}

/// Diagnostic overlay: loose shader overrides may shadow the leased product databases.
pub fn native_products_read_only() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("ZELDA_NATIVE_PRODUCTS_READ_ONLY").is_some_and(|v| v == "1")
    })
}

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

/// Failure from a platform call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// `errno` from the kernel, or a pthread error returned directly.
    Os(i32),
    /// A path or text did not fit the caller's buffer.
    TooLong,
    /// This host cannot perform the operation.
    Unavailable,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Os(code) => {
                let err = std::io::Error::from_raw_os_error(*code);
                write!(f, "{err}")
            }
            Error::TooLong => write!(f, "platform buffer is too small"),
            Error::Unavailable => write!(f, "platform operation is unavailable"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Os(err.raw_os_error().unwrap_or(libc::EIO))
    }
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
