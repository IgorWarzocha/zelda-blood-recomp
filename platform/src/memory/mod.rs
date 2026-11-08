//! Virtual memory and crash reporting.
//!
//! Ranges are reserved at fixed addresses below [`crate::ADDRESS_SPACE_END`]
//! and committed, decommitted, and protected at [`crate::PAGE_SIZE`].
//! One write-fault hook and one crash hook exist per process. The write-fault
//! hook runs first.

mod access;
mod fault;
mod region;
mod table;
mod watch;

pub use access::{is_readable, read_bytes, Aligned};
pub use fault::{set_crash_hook, set_write_fault_hook, Crash, FaultAccess};
pub use region::{alloc_permanent, commit, decommit, page_state, protect, reserve, PageRun, PageState, Protect};
pub use watch::written_pages;
