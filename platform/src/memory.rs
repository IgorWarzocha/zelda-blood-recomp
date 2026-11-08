//! Virtual memory and crash reporting.
//!
//! Ranges are reserved at fixed addresses below [`crate::ADDRESS_SPACE_END`]
//! and committed, decommitted, and protected at [`crate::PAGE_SIZE`].
//! One write-fault hook and one crash hook exist per process. The write-fault
//! hook runs first.

use crate::{pending, Address, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protect {
    None,
    Read,
    ReadWrite,
}

/// State of one page, and how far that state runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageState {
    /// Not reserved by this process.
    Free,
    Reserved,
    Committed(Protect),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageRun {
    pub state: PageState,
    /// End of the run of pages in `state`, at most the limit that was asked.
    pub end: Address,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FaultAccess {
    Read,
    Write,
    Execute,
}

/// A crash in this executable's own code. The hook reports it and must end
/// the process. Faults in other modules are left to the operating system.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Crash {
    pub what: &'static str,
    /// Signal number on Linux.
    pub code: u32,
    pub instruction: Address,
    pub executable_offset: u64,
    /// Data access that faulted, when the crash was an access.
    pub access: Option<(FaultAccess, Address)>,
    /// Abort and invalid-parameter frames in this executable, innermost first.
    /// Empty for a fault, whose instruction is exact.
    pub frames: Vec<Address>,
}

/// Reserves `[addr, addr + len)` inaccessible, exactly there.
///
/// Fails when any of the range is taken. `watch` tracks writes for
/// [`written_pages`].
pub fn reserve(_addr: Address, _len: u64, _watch: bool) -> Result<()> {
    pending()
}

/// Read-write memory anywhere, zero-filled, backed as pages are first written.
/// Kept until process exit.
pub fn alloc_permanent(_len: usize) -> Result<&'static mut [u8]> {
    pending()
}

pub fn commit(_addr: Address, _len: usize) -> Result<()> {
    pending()
}

/// Drops the contents. The pages read as zero once committed again.
pub fn decommit(_addr: Address, _len: u64) -> Result<()> {
    pending()
}

/// Changes protection of committed pages.
pub fn protect(_addr: Address, _len: u64, _protect: Protect) -> Result<()> {
    pending()
}

pub fn page_state(_addr: Address, _limit: Address) -> Result<PageRun> {
    pending()
}

/// Pages of a watched reservation written since the last reset, in address
/// order. `reset` marks the reported pages unwritten.
///
/// `Ok(None)` when writes to the range are not tracked.
pub fn written_pages(
    _addr: Address,
    _len: u64,
    _max_pages: usize,
    _reset: bool,
) -> Result<Option<Vec<Address>>> {
    pending()
}

/// `hook` returns `true` when it made the page writable and the write should
/// retry, `false` to let the fault continue to the crash hook.
pub fn set_write_fault_hook(_hook: fn(Address) -> bool) -> Result<()> {
    pending()
}

pub fn set_crash_hook(_hook: fn(&Crash)) -> Result<()> {
    pending()
}

/// Copies `out.len()` bytes. Failure means the memory is unmapped, not a crash.
pub fn read_bytes(_addr: Address, _out: &mut [u8]) -> Result<()> {
    pending()
}

pub fn is_readable(_addr: Address, _len: u64) -> Result<bool> {
    pending()
}

/// Allocation freed with [`Aligned::free`]. The pointer is aligned to `align`.
#[derive(Debug)]
pub struct Aligned {
    _private: (),
}

impl Aligned {
    pub fn allocate(_size: usize, _align: usize) -> Result<Self> {
        pending()
    }

    pub fn free(self) -> Result<()> {
        pending()
    }
}
