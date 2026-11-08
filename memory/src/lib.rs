//! Guest address space and memory operations.
//!
//! Guest addresses currently equal host addresses. This module records that
//! and does not implement it: a [`GuestAddr`] is not a host pointer, and
//! nothing here reserves, maps, or reads host memory.
//!
//! The fixed windows are the module base, the kernel region, and the
//! host-function addresses. Stack, heap, and alias placement happen at
//! start-up and are left unimplemented. Numbers follow `runtime/host.h` and
//! `runtime/memory.c`.

#![forbid(unsafe_code)]

/// Scaffold result. No memory operation is implemented.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unimplemented,
}

/// Guest virtual address.
///
/// Guest addresses currently equal host addresses. That equality is not
/// implemented: there is no conversion to a host pointer or a host mapping.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    pub const fn get(self) -> u64 {
        self.0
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
    assert!(MODULE_WINDOW_BASE.get() < KERNEL_BASE.get());
    assert!(KERNEL_BASE.get() + KERNEL_SIZE == HOSTFN_BASE.get());
    assert!(HOSTFN_BASE.get() + HOSTFN_SIZE <= ADDRESS_LIMIT);
    assert!(PAGE_SIZE == 0x1000);
    assert!(FREEZE_SIZE == 1 << 21);
};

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

/// Guest address space.
///
/// Owns the fixed map and the memory operations on it. Placement is not implemented.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct AddressSpace {
    phase: Phase,
}

impl AddressSpace {
    pub const fn unreserved() -> Self {
        Self {
            phase: Phase::Unreserved,
        }
    }

    pub const fn phase(self) -> Phase {
        self.phase
    }

    const fn pending<T>(self) -> Result<T, Error> {
        match self.phase {
            Phase::Unreserved | Phase::Reserved => Err(Error::Unimplemented),
        }
    }

    /// Reserve every region (`mem_init`). Not implemented.
    pub const fn reserve(self) -> Result<Self, Error> {
        self.pending()
    }

    /// Placed regions (`mem_layout`). Not implemented.
    pub const fn layout(self) -> Result<GuestLayout, Error> {
        self.pending()
    }

    /// SetHeapSize (0x01). Success is the heap base. Not implemented.
    pub const fn set_heap_size(self, size: u64) -> Result<GuestAddr, Error> {
        let _size = size;
        self.pending()
    }

    /// SetMemoryPermission (0x02). Not implemented.
    pub const fn set_permission(
        self,
        addr: GuestAddr,
        size: u64,
        perm: Permission,
    ) -> Result<SvcResult, Error> {
        let _args = (addr, size, perm);
        self.pending()
    }

    /// SetMemoryAttribute (0x03). Not implemented.
    pub const fn set_attribute(
        self,
        addr: GuestAddr,
        size: u64,
        mask: MemoryAttr,
        attr: MemoryAttr,
    ) -> Result<SvcResult, Error> {
        let _args = (addr, size, mask, attr);
        self.pending()
    }

    /// MapMemory (0x04). Moves a stack from heap or alias into the stack region. Not implemented.
    pub const fn map(self, dst: GuestAddr, src: GuestAddr, size: u64) -> Result<SvcResult, Error> {
        let _args = (dst, src, size);
        self.pending()
    }

    /// UnmapMemory (0x05). Not implemented.
    pub const fn unmap(
        self,
        dst: GuestAddr,
        src: GuestAddr,
        size: u64,
    ) -> Result<SvcResult, Error> {
        let _args = (dst, src, size);
        self.pending()
    }

    /// QueryMemory (0x06). Not implemented.
    pub const fn query(self, addr: GuestAddr) -> Result<MemoryInfo, Error> {
        let _addr = addr;
        self.pending()
    }

    /// MapPhysicalMemory (0x2C), into the alias region. Not implemented.
    pub const fn map_physical(self, addr: GuestAddr, size: u64) -> Result<SvcResult, Error> {
        let _args = (addr, size);
        self.pending()
    }

    /// UnmapPhysicalMemory (0x2D). Not implemented.
    pub const fn unmap_physical(self, addr: GuestAddr, size: u64) -> Result<SvcResult, Error> {
        let _args = (addr, size);
        self.pending()
    }

    /// GetInfo for a memory id. `Ok(None)` would mean the id is not a memory id. Not implemented.
    pub const fn info(self, id: u32) -> Result<Option<u64>, Error> {
        let _id = id;
        self.pending()
    }

    /// Zeroed guest-visible allocation in the kernel region (`mem_kernel_alloc`).
    ///
    /// Returns a guest address. Not implemented.
    pub const fn kernel_alloc(self, size: u64, align: u64) -> Result<GuestAddr, Error> {
        let _args = (size, align);
        self.pending()
    }

    /// Return a kernel-region block (`mem_kernel_free`). Not implemented.
    pub const fn kernel_free(self, addr: GuestAddr, size: u64) -> Result<(), Error> {
        let _args = (addr, size);
        self.pending()
    }

    /// Pages written since the last reset (`mem_written_pages`).
    ///
    /// Fills `pages` with 4 KiB addresses, at most `pages.len()`. A page past
    /// that stays reported. The range must lie in the stack/heap block or the
    /// alias region. Not implemented.
    pub fn written_pages(
        self,
        addr: GuestAddr,
        size: u64,
        pages: &mut [GuestAddr],
    ) -> Result<u64, Error> {
        let _args = (addr, size, pages);
        self.pending()
    }

    /// Same as [`Self::written_pages`] without resetting the watch (`mem_written_peek`).
    pub fn written_peek(
        self,
        addr: GuestAddr,
        size: u64,
        pages: &mut [GuestAddr],
    ) -> Result<u64, Error> {
        let _args = (addr, size, pages);
        self.pending()
    }

    /// Make one [`FREEZE_SIZE`] region read-only until a write or [`Self::thaw`].
    ///
    /// `Ok(true)` means frozen or already frozen. Not implemented.
    pub const fn freeze(self, addr: GuestAddr) -> Result<bool, Error> {
        let _addr = addr;
        self.pending()
    }

    /// Whether the [`FREEZE_SIZE`] region containing `addr` is frozen. Not implemented.
    pub const fn frozen(self, addr: GuestAddr) -> Result<bool, Error> {
        let _addr = addr;
        self.pending()
    }

    /// Make frozen regions over `[addr, addr + size)` writable (`mem_thaw`). Not implemented.
    pub const fn thaw(self, addr: GuestAddr, size: u64) -> Result<(), Error> {
        let _args = (addr, size);
        self.pending()
    }

    /// Regions frozen now, and freeze and thaw counts since the last call. Not implemented.
    pub const fn freeze_stats(self) -> Result<FreezeStats, Error> {
        self.pending()
    }
}
