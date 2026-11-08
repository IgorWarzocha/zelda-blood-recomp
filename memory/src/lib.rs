//! Guest address space and memory operations.
//!
//! Guest addresses currently equal host addresses. [`GuestAddr::as_host_ptr`]
//! is that pointer. [`AddressSpace::map`] copies between two of them the way
//! `mem_map` does, [`AddressSpace::read`] follows `plat_mem_read`, and
//! [`AddressSpace::write`] stores through the pointer the way `ST8` does.
//!
//! The fixed windows are the module base, the kernel region, and the
//! host-function addresses. Stack, heap, and alias placement happen in
//! [`AddressSpace::reserve`], following `mem_init`. Numbers follow
//! `runtime/host.h` and `runtime/memory.c`.

#![deny(unsafe_code)]

mod host;
mod space;

pub use space::AddressSpace;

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

/// Guest virtual address.
///
/// Guest addresses currently equal host addresses.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    /// Host pointer for this address.
    ///
    /// The current runtime uses identity mapping: the guest address is the
    /// host address.
    pub const fn as_host_ptr(self) -> *mut u8 {
        self.0 as usize as *mut u8
    }

    /// `LD8` from `runtime/cpu.h`. The address is the host address.
    ///
    /// # Safety
    ///
    /// `self` must be mapped readable for one byte, as a generated load requires.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn load_u8(self) -> u8 {
        host::load_u8(self.0)
    }

    /// `LD16`. Unaligned, matching the packed guest load.
    ///
    /// # Safety
    ///
    /// `self` must be mapped readable for two bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn load_u16(self) -> u16 {
        host::load_u16(self.0)
    }

    /// `LD32`. Unaligned, matching the packed guest load.
    ///
    /// # Safety
    ///
    /// `self` must be mapped readable for four bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn load_u32(self) -> u32 {
        host::load_u32(self.0)
    }

    /// `LD64`. Unaligned, matching the packed guest load.
    ///
    /// # Safety
    ///
    /// `self` must be mapped readable for eight bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn load_u64(self) -> u64 {
        host::load_u64(self.0)
    }

    /// `ST8`. The address is the host address.
    ///
    /// # Safety
    ///
    /// `self` must be mapped writable for one byte, as a generated store requires.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn store_u8(self, value: u8) {
        host::store_u8(self.0, value);
    }

    /// `ST16`. Unaligned, matching the packed guest store.
    ///
    /// # Safety
    ///
    /// `self` must be mapped writable for two bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn store_u16(self, value: u16) {
        host::store_u16(self.0, value);
    }

    /// `ST32`. Unaligned, matching the packed guest store.
    ///
    /// # Safety
    ///
    /// `self` must be mapped writable for four bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn store_u32(self, value: u32) {
        host::store_u32(self.0, value);
    }

    /// `ST64`. Unaligned, matching the packed guest store.
    ///
    /// # Safety
    ///
    /// `self` must be mapped writable for eight bytes.
    #[allow(unsafe_code)]
    #[inline]
    pub unsafe fn store_u64(self, value: u64) {
        host::store_u64(self.0, value);
    }
}

/// Every guest-visible region lies below this (`RT_ADDRESS_LIMIT`, 2^39).
pub const ADDRESS_LIMIT: u64 = 1 << 39;

/// Start of the fixed module window. Individual bases come from the layout.
pub const MODULE_WINDOW_BASE: GuestAddr = GuestAddr::new(0x70_0000_0000);

/// Kernel region (`RT_KERNEL_BASE`): TLR, TLS, and host objects the guest reads.
pub const KERNEL_BASE: GuestAddr = GuestAddr::new(0x70_1000_0000);

/// Byte length of the kernel region (`RT_KERNEL_SIZE`, 256 MiB).
pub const KERNEL_SIZE: u64 = 0x1000_0000;

/// Synthetic host-function window (`RT_HOSTFN_BASE`). Never guest-accessible.
pub const HOSTFN_BASE: GuestAddr = GuestAddr::new(0x70_2000_0000);

/// Byte length of the host-function window (`RT_HOSTFN_SIZE`, 1 MiB).
pub const HOSTFN_SIZE: u64 = 0x10_0000;

/// Commit and query granularity.
pub const PAGE_SIZE: u64 = 0x1000;

/// `mem_freeze` covers one aligned region of this size (2 MiB).
pub const FREEZE_SIZE: u64 = 1 << 21;

const _: () = {
    assert!(usize::BITS >= 64);
    assert!(MODULE_WINDOW_BASE.get() < KERNEL_BASE.get());
    assert!(KERNEL_BASE.get() + KERNEL_SIZE == HOSTFN_BASE.get());
    assert!(HOSTFN_BASE.get() + HOSTFN_SIZE <= ADDRESS_LIMIT);
    assert!(PAGE_SIZE == 0x1000);
    assert!(FREEZE_SIZE == 1 << 21);
};

/// One loaded module image (`RtLoaded` fields `mem_query` and `SetMemoryPermission` use).
///
/// `text_end` and `data_off` are byte offsets from `base`. `size` includes bss.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ModuleImage {
    pub name: &'static str,
    pub base: GuestAddr,
    pub size: u64,
    pub text_end: u64,
    pub data_off: u64,
}

/// Half-open guest interval (`RtRange`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Range {
    pub base: GuestAddr,
    pub size: u64,
}

/// Regions of one guest address space (`RtGuestLayout`).
///
/// `kernel` and `hostfn` are the fixed windows. The other ranges are placed
/// at start-up. `pool` is the application pool size in bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct GuestLayout {
    pub aslr: Range,
    pub stack: Range,
    pub heap: Range,
    pub alias: Range,
    pub kernel: Range,
    pub hostfn: Range,
    pub pool: u64,
}

/// Horizon memory state values this runtime reports.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u32)]
pub enum MemoryState {
    Free = 0,
    Code = 3,
    CodeData = 4,
    Normal = 5,
    Stack = 0xB,
    ThreadLocal = 0xC,
    Inaccessible = 0x10,
}

/// Horizon permission values this runtime reports.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u32)]
pub enum Permission {
    None = 0,
    Read = 1,
    ReadWrite = 3,
    ReadExecute = 5,
}

/// Horizon memory attribute bits (`RtMemoryInfo.attr`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct MemoryAttr(u32);

impl MemoryAttr {
    pub const NONE: Self = Self(0);
    /// Irreversible RELRO lock. The only attribute `SetMemoryAttribute` accepts here.
    pub const PERMISSION_LOCKED: Self = Self(16);
    /// `mem_query` reports this on a stack-map source (unmapped, still Normal).
    pub const STACK_SOURCE: Self = Self(4);

    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u32 {
        self.0
    }
}

/// Horizon memory query record (`RtMemoryInfo`), without the C padding field.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct MemoryInfo {
    pub base: GuestAddr,
    pub size: u64,
    pub state: MemoryState,
    pub attr: MemoryAttr,
    pub perm: Permission,
    pub ipc: u32,
    pub device: u32,
}

/// Result codes the memory SVCs return (`R_*` in `runtime/memory.c`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SvcResult(u32);

impl SvcResult {
    pub const OK: Self = Self(0);
    /// Misaligned address.
    pub const INVALID_ADDRESS: Self = Self(0xcc01);
    pub const INVALID_SIZE: Self = Self(0xca01);
    pub const INVALID_NEW_PERMISSION: Self = Self(0xd801);
    /// InvalidCurrentMemory.
    pub const INVALID_STATE: Self = Self(0xd401);
    pub const INVALID_REGION: Self = Self(0xdc01);
    pub const LIMIT_REACHED: Self = Self(0x10801);

    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    pub const fn is_ok(self) -> bool {
        self.0 == Self::OK.0
    }
}

/// GetInfo ids `mem_info` answers. Any other id is not a memory id.
pub mod info_id {
    pub const ALIAS_REGION_ADDRESS: u32 = 2;
    pub const ALIAS_REGION_SIZE: u32 = 3;
    pub const HEAP_REGION_ADDRESS: u32 = 4;
    pub const HEAP_REGION_SIZE: u32 = 5;
    pub const TOTAL_MEMORY_SIZE: u32 = 6;
    pub const USED_MEMORY_SIZE: u32 = 7;
    pub const ASLR_REGION_ADDRESS: u32 = 12;
    pub const ASLR_REGION_SIZE: u32 = 13;
    pub const STACK_REGION_ADDRESS: u32 = 14;
    pub const STACK_REGION_SIZE: u32 = 15;
    pub const SYSTEM_RESOURCE_SIZE_TOTAL: u32 = 16;
    pub const SYSTEM_RESOURCE_SIZE_USED: u32 = 17;
    pub const TOTAL_NON_SYSTEM_MEMORY_SIZE: u32 = 21;
    pub const USED_NON_SYSTEM_MEMORY_SIZE: u32 = 22;
    pub const ALIAS_REGION_EXTRA_SIZE: u32 = 28;
}

/// Counts from `mem_freeze_stats` since the previous read.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FreezeStats {
    pub frozen: u64,
    pub freezes: u64,
    pub fault_thaws: u64,
    pub other_thaws: u64,
}

/// Whether start-up has reserved the guest map.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Phase {
    Unreserved,
    Reserved,
}
