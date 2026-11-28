//! Identifiers and result codes shared by threads, virtual cores, and SVCs.

/// Switch 2 application cores 0–5 (`NCORE`).
pub const CORE_COUNT: usize = 6;

/// GetInfo id 0. Bits 0–5.
pub const CORE_MASK: u64 = 0x3f;

/// CreateThread and SetThreadPriority accept this inclusive range.
pub const PRIORITY_MIN: u8 = 28;
pub const PRIORITY_MAX: u8 = 59;

/// GetInfo id 1. Bits [`PRIORITY_MIN`] through [`PRIORITY_MAX`].
pub const PRIORITY_MASK: u64 = 0x0FFF_FFFF_F000_0000;

/// First guest thread id (`g_next_id`).
pub const FIRST_THREAD_ID: u64 = 0x51;

/// Handle slots (`MAX_H`).
pub const HANDLE_CAP: usize = 4096;

/// `ArbitrateLock` sees this bit set in the lock word when waiters exist.
pub const WAITERS_BIT: u32 = 0x4000_0000;

/// Horizon module-1 results used by `kernel.c` and `svc.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum KernelResult {
    Ok = 0,
    InvalidAddress = 0xCC01,
    OutOfResource = 0xCE01,
    InvalidStateMem = 0xD401,
    BadHandle = 0xE401,
    Timeout = 0xEA01,
    Cancelled = 0xEC01,
    InvalidEnum = 0xF001,
    BadState = 0xFA01,
}

impl KernelResult {
    pub const fn code(self) -> u32 {
        self as u32
    }
}

/// Process-fatal condition. The C runtime calls `rt_fatal` for these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// A guest load or store could not access the requested span.
    Memory {
        addr: u64,
        size: u64,
        write: bool,
    },
    /// Another user panicked while holding the shared guest map.
    MemoryPoisoned,
    /// The authoritative map refused a kernel-region allocation.
    MemoryAllocation {
        size: u64,
        align: u64,
        source: memory::Error,
    },
    /// The authoritative map could not supply a GetInfo value.
    MemoryInfo {
        id: u32,
        source: memory::Error,
    },
    HandleTableFull,
    NoGuestThread,
    NotRunning,
    Pending,
    EmptyCoreMask,
    MainExists,
    MainStack,
    FiberRunning,
    FiberMissing,
    FiberFinished,
    FiberLimit,
    GuestBreak {
        reason: u64,
        info: u64,
        size: u64,
        result: Option<u32>,
        lr: u64,
    },
    Svc {
        imm: u32,
    },
}

/// Scaffold failure. Guest-visible codes stay in [`KernelResult`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KernelError {
    Unimplemented,
    Guest(KernelResult),
    Fatal(Fault),
}

/// Horizon priority. A lower value runs first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Priority(u8);

impl Priority {
    pub const MAIN: Self = Self(44);

    pub const fn new(raw: u8) -> Option<Self> {
        if raw >= PRIORITY_MIN && raw <= PRIORITY_MAX {
            Some(Self(raw))
        } else {
            None
        }
    }

    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// Virtual core index, 0..[`CORE_COUNT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CoreId(u8);

impl CoreId {
    pub const MAIN: Self = Self(0);

    pub const fn new(raw: u8) -> Option<Self> {
        if (raw as usize) < CORE_COUNT {
            Some(Self(raw))
        } else {
            None
        }
    }

    pub const fn index(self) -> u8 {
        self.0
    }
}

/// CreateThread's ideal-core argument.
///
/// Horizon accepts a concrete core, or `-2` (`IdealCoreUseProcessValue`), which
/// is this process's ideal core. `main.npdm` names core 0. The new thread may
/// run on that core alone until `SetThreadCoreMask` widens the mask. `-1` and
/// `-3` are not create arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateCore {
    /// `-2`. Ideal core is [`CoreId::MAIN`].
    ProcessIdeal,
    /// Concrete core. The affinity mask is that core alone.
    Ideal(CoreId),
}

impl CreateCore {
    pub const fn from_create_arg(raw: i32) -> Option<Self> {
        match raw {
            -2 => Some(Self::ProcessIdeal),
            0..=5 => Some(Self::Ideal(CoreId(raw as u8))),
            _ => None,
        }
    }

    /// Ideal core written on the thread.
    pub const fn initial_ideal(self) -> CoreId {
        match self {
            Self::Ideal(core) => core,
            Self::ProcessIdeal => CoreId::MAIN,
        }
    }

    /// Affinity written on the thread: the ideal core alone.
    pub const fn initial_affinity(self) -> AffinityMask {
        AffinityMask::single(self.initial_ideal())
    }
}

/// Bit `c` set means the thread may run on core `c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AffinityMask(u64);

impl AffinityMask {
    pub const fn new(bits: u64) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub const fn single(core: CoreId) -> Self {
        Self(1u64 << core.index())
    }

    pub const fn allows(self, core: CoreId) -> bool {
        (self.0 >> core.index()) & 1 == 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThreadId(u64);

impl ThreadId {
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Why a thread sits on the wait list. Values match `KERN_WAIT_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WaitKind {
    None = 0,
    Lock = 1,
    Condvar = 2,
    Address = 3,
    Sync = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EventId(u64);

impl EventId {
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FiberId(u64);

impl FiberId {
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// IPC owns the session. The kernel stores the id in the handle table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(u64);

impl SessionId {
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// IPC owns the transfer memory. The kernel stores the id in the handle table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TransferMemoryId(u64);

impl TransferMemoryId {
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}
