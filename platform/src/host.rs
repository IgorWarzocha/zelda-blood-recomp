//! Process, desktop integration, dynamic libraries, machine load, and children.
//!
//! Load samples come from procfs and sysfs. A number the system does not give
//! is [`None`]. Linux names the GPU by PCI bus; an adapter LUID is ignored.
//! Child processes start one at a time so none inherits another child's pipes.
//! Their stderr is discarded.

use crate::{pending, Address, Result};

/// Wall-clock fields corresponding to `struct tm`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CivilTime {
    pub year: i32,
    /// 1 through 12.
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// 0 is Sunday.
    pub weekday: u8,
    /// 0 through 365.
    pub year_day: u16,
    pub is_dst: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModuleAt {
    pub name: String,
    pub base: Address,
}

/// Ends the process at once. Other threads stop, and `atexit` handlers do not run.
pub fn exit(_code: i32) -> Result<()> {
    pending()
}

/// Starts this executable again with the same arguments and replaces this
/// process. Environment changes made before the call are passed on.
pub fn reexec() -> Result<()> {
    pending()
}

/// `None` removes the variable.
pub fn set_env(_name: &str, _value: Option<&str>) -> Result<()> {
    pending()
}

/// UTF-8 value. Unset, empty, or too long for `out` is [`None`].
pub fn env(_name: &str, _out: &mut [u8]) -> Result<Option<usize>> {
    pending()
}

pub fn process_id() -> Result<u32> {
    pending()
}

/// CPU time since the process started, user and kernel. `None` when unknown.
pub fn process_cpu_time() -> Result<Option<u64>> {
    pending()
}

/// Wall time since the process started. `None` when unknown.
pub fn process_uptime() -> Result<Option<u64>> {
    pending()
}

/// Nanoseconds since 1970.
pub fn unix_time_ns() -> Result<u64> {
    pending()
}

pub fn local_time_now() -> Result<CivilTime> {
    pending()
}

pub fn local_time(_unix_s: i64) -> Result<CivilTime> {
    pending()
}

pub fn utc_time(_unix_s: i64) -> Result<CivilTime> {
    pending()
}

/// Standard offset of the local zone, seconds west of UTC.
pub fn timezone_west() -> Result<i64> {
    pending()
}

/// Runs this executable again with `env_name=env_value` set.
///
/// Stdout and stderr are written into `output`, truncated to its length.
/// `timeout_ms` `None` waits without a limit. The value is the exit code.
pub fn run_self(
    _env_name: &str,
    _env_value: &str,
    _output: &mut [u8],
    _timeout_ms: Option<u32>,
) -> Result<i32> {
    pending()
}

/// Cryptographically random bytes.
pub fn random(_out: &mut [u8]) -> Result<()> {
    pending()
}

pub fn exe_path(_out: &mut [u8]) -> Result<()> {
    pending()
}

pub fn exe_base() -> Result<Address> {
    pending()
}

/// Module holding `addr`: file name without directories, and its load address.
pub fn module_of(_addr: Address) -> Result<Option<ModuleAt>> {
    pending()
}

/// BCP-47 tag such as `ru-RU`. Empty when the system gives none.
pub fn ui_language() -> Result<&'static str> {
    pending()
}

/// Regional format as a BCP-47 tag. Empty when the system gives none.
pub fn user_locale() -> Result<&'static str> {
    pending()
}

/// System font for a catalog language (`ja`, `ko`, `zh-Hans`, `zh-Hant`).
pub fn font_path(_lang: &str, _out: &mut [u8]) -> Result<()> {
    pending()
}

/// Operating system and build, for example a Linux release string.
pub fn os_version(_out: &mut [u8]) -> Result<()> {
    pending()
}

/// Writes the path stderr is writing to. `Ok(false)` when stderr is not a file.
pub fn stderr_path(_out: &mut [u8]) -> Result<bool> {
    pending()
}

pub fn set_clipboard(_utf8: &str) -> Result<()> {
    pending()
}

/// Shows `path` in the file manager.
pub fn open_folder(_path: &str) -> Result<()> {
    pending()
}

/// A library loaded at run time. A bare name is searched in the system
/// directories only.
#[derive(Debug)]
pub struct Library {
    _private: (),
}

impl Library {
    pub fn open(_name: &str) -> Result<Self> {
        pending()
    }

    pub fn symbol(&self, _name: &str) -> Result<*mut ()> {
        pending()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuLoad {
    pub total_pct: Option<f32>,
    pub process_pct: Option<f32>,
    pub temp_c: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuLoad {
    pub load_pct: Option<f32>,
    pub vram_used_mb: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MemoryLoad {
    pub used_mb: Option<f32>,
    pub total_mb: Option<f32>,
    pub process_mb: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CommitLoad {
    pub process_mb: Option<f64>,
    pub used_mb: Option<f64>,
    pub limit_mb: Option<f64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessMemory {
    pub resident: Option<u64>,
    pub private_bytes: Option<u64>,
}

/// Counters for the performance overlay. The first CPU sample has no delta.
#[derive(Debug)]
pub struct Load {
    _private: (),
}

impl Load {
    /// `pci_bus` `None` means the bus is unknown and the busiest adapter is used.
    pub fn open(_pci_bus: Option<u32>) -> Result<Self> {
        pending()
    }

    pub fn close(self) -> Result<()> {
        pending()
    }

    pub fn cpu(&mut self) -> Result<CpuLoad> {
        pending()
    }

    pub fn gpu(&self) -> Result<GpuLoad> {
        pending()
    }
}

pub fn memory_load() -> Result<MemoryLoad> {
    pending()
}

pub fn commit_load() -> Result<CommitLoad> {
    pending()
}

pub fn process_memory() -> Result<ProcessMemory> {
    pending()
}

/// Child process with stdin and stdout piped here.
#[derive(Debug)]
pub struct Child {
    _private: (),
}

impl Child {
    /// Starts `exe` with one optional argument. Children start one at a time.
    pub fn start(_exe: &str, _arg: Option<&str>) -> Result<Self> {
        pending()
    }

    /// Kills the child and drops the pipes.
    pub fn stop(self) -> Result<()> {
        pending()
    }

    pub fn write_all(&mut self, _data: &[u8]) -> Result<()> {
        pending()
    }

    /// Bytes read, at least one on a live pipe. `Ok(0)` means the pipe broke.
    pub fn read(&mut self, _buf: &mut [u8]) -> Result<usize> {
        pending()
    }
}
