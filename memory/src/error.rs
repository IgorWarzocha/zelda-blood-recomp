use super::SvcResult;

/// A host operation failed, or the call was made before the map existed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// [`AddressSpace::reserve`] has not succeeded.
    Unreserved,
    /// A fixed region was already occupied.
    ///
    /// `mem_init` re-executes the process. Partial reservations from the
    /// attempt are released so the caller can retry.
    RegionTaken(&'static str),
    /// Commit, decommit, or protect failed. The C runtime exits the process.
    Host {
        what: &'static str,
        addr: u64,
        size: u64,
    },
    /// `plat_mem_read` could not copy the range.
    Unreadable { addr: u64, size: u64 },
    /// The range is not committed read-write, so a store would fault.
    NotWritable { addr: u64, size: u64 },
    /// The module list was empty, did not fit below the kernel region, or a
    /// loaded image did not match that window.
    Window,
    /// The main stack is misaligned or outside the reserved stack region.
    Stack,
    /// `TOTK_APP_POOL` was 0, or the default pool overflowed.
    Pool,
    /// The alias page map could not be allocated.
    OutOfMemory,
    /// `mem_kernel_alloc` rejected the alignment.
    BadAlign { align: u64 },
    /// `mem_kernel_alloc` rejected the size.
    TooLarge { size: u64 },
    /// The kernel region has no room for the block.
    Exhausted,
    /// `mem_kernel_free` was not given an address in the kernel region.
    NotKernel { addr: u64 },
    /// `SetHeapSize` refused the size ([`SvcResult::INVALID_STATE`]).
    HeapSize(SvcResult),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unreserved => write!(f, "guest memory is not reserved"),
            Error::RegionTaken(what) => write!(f, "{what} is not free"),
            Error::Host { what, addr, size } => {
                write!(f, "memory: {what} {addr:#x}+{size:#x} failed")
            }
            Error::Unreadable { addr, size } => {
                write!(f, "guest read {addr:#x}+{size:#x} is not mapped")
            }
            Error::NotWritable { addr, size } => {
                write!(f, "guest write {addr:#x}+{size:#x} is not writable")
            }
            Error::Window => write!(f, "module window does not fit the guest map"),
            Error::Stack => write!(f, "main stack is outside the reserved stack region"),
            Error::Pool => write!(f, "application pool is 0"),
            Error::OutOfMemory => write!(f, "alias page map could not be allocated"),
            Error::BadAlign { align } => {
                write!(f, "kernel allocation alignment {align:#x} is not usable")
            }
            Error::TooLarge { size } => {
                write!(f, "kernel allocation of {size:#x} bytes is too large")
            }
            Error::Exhausted => write!(f, "kernel region is exhausted"),
            Error::NotKernel { addr } => write!(f, "{addr:#x} is not in the kernel region"),
            Error::HeapSize(result) => {
                write!(f, "SetHeapSize refused the size ({:#x})", result.get())
            }
        }
    }
}

impl std::error::Error for Error {}
