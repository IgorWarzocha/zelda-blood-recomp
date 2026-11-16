//! Virtual memory and crash reporting.
//!
//! Ranges are reserved at fixed addresses below [`crate::ADDRESS_SPACE_END`]
//! and committed, decommitted, and protected at [`crate::PAGE_SIZE`].
//! One write-fault hook and one crash hook exist per process. The write-fault
//! hook runs first.

mod access;
mod admission;
mod cgroup;
mod fault;
mod pressure;
mod region;
mod table;
mod watch;

pub use access::{Aligned, is_readable, read_bytes};
pub use admission::{
    CompilationPermit, CompilationWait, DriverAdmission, DriverAdmissionRequest, DriverKind,
    IsolatedAdmissionRequest,
};
pub use fault::{Crash, FaultAccess, set_crash_hook, set_write_fault_hook};
pub use pressure::{
    HeapRelease, HeapUsage, MemoryPressure, heap_usage, memory_headroom, memory_pressure,
    release_idle_heap, resident_bytes,
};
pub use region::{
    PageRun, PageState, Protect, alloc_permanent, commit, decommit, page_state, protect, reserve,
};
pub use watch::written_pages;
