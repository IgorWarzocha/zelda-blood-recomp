//! Process, desktop integration, dynamic libraries, machine load, and children.
//!
//! Load samples come from procfs and sysfs. Linux names the GPU by PCI bus.
//! Child stderr is discarded.

mod argv;
mod child;
mod clock;
mod desktop;
mod launch;
mod library;
mod load;
mod meminfo;
mod process;
mod text;

pub use child::Child;
pub use clock::{
    local_time, local_time_now, process_cpu_time, process_uptime, timezone_west, unix_time_ns, utc_time, CivilTime,
};
pub use desktop::{open_folder, set_clipboard};
pub use launch::run_self;
pub use library::Library;
pub use load::{CpuLoad, GpuLoad, Load};
pub use meminfo::{commit_load, memory_load, process_memory, CommitLoad, MemoryLoad, ProcessMemory};
pub use process::{env, exe_base, exe_path, exit, module_of, process_id, random, reexec, set_env, ModuleAt};
pub use text::{font_path, os_version, stderr_path, ui_language, user_locale};
