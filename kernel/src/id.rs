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

/// Scaffold failure. Guest-visible codes stay in [`KernelResult`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KernelError {
    Unimplemented,
    Guest(KernelResult),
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

/// CreateThread's ideal-core argument. Accepts -3..=2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateCore {
    Negative(i8),
    Ideal(CoreId),
}

impl CreateCore {
    /// Affinity stored when the argument is negative: cores 0–2.
    pub const APPLICATION: AffinityMask = AffinityMask(0b111);

    pub const fn from_create_arg(raw: i32) -> Option<Self> {
        match raw {
            -3..=-1 => Some(Self::Negative(raw as i8)),
            0..=2 => Some(Self::Ideal(CoreId(raw as u8))),
            _ => None,
        }
    }

    /// Ideal core written on the thread. Negatives become [`CoreId::MAIN`].
    pub const fn initial_ideal(self) -> CoreId {
        match self {
            Self::Ideal(core) => core,
            Self::Negative(_) => CoreId::MAIN,
        }
    }

    pub const fn initial_affinity(self) -> AffinityMask {
        match self {
            Self::Ideal(core) => AffinityMask::single(core),
            Self::Negative(_) => Self::APPLICATION,
        }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Handle(u32);

impl Handle {
    /// `KERN_H_CURRENT_THREAD`.
    pub const CURRENT_THREAD: Self = Self(0xFFFF_8000);

    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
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

/// Handle kinds. Session is 4 and transfer memory is 5, matching `host.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HandleKind {
    Free = 0,
    Thread = 1,
    EventReadable = 2,
    EventWritable = 3,
    Session = 4,
    TransferMemory = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventEnd {
    Readable,
    Writable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandleObject {
    Thread(ThreadId),
    Event { id: EventId, end: EventEnd },
    Session(SessionId),
    TransferMemory(TransferMemoryId),
}

impl HandleObject {
    pub const fn kind(&self) -> HandleKind {
        match self {
            Self::Thread(_) => HandleKind::Thread,
            Self::Event {
                end: EventEnd::Readable,
                ..
            } => HandleKind::EventReadable,
            Self::Event {
                end: EventEnd::Writable,
                ..
            } => HandleKind::EventWritable,
            Self::Session(_) => HandleKind::Session,
            Self::TransferMemory(_) => HandleKind::TransferMemory,
        }
    }
}

/// Fixed handle table. Insert and lookup are unimplemented.
#[derive(Clone, Debug)]
pub struct HandleTable {
    slots: Vec<Option<HandleObject>>,
}

impl HandleTable {
    pub fn new() -> Self {
        Self {
            slots: vec![None; HANDLE_CAP],
        }
    }

    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn get(&self, handle: Handle) -> Result<Option<&HandleObject>, KernelError> {
        let _ = handle;
        Err(KernelError::Unimplemented)
    }

    pub fn insert(&mut self, object: HandleObject) -> Result<Handle, KernelError> {
        let _ = object;
        Err(KernelError::Unimplemented)
    }

    pub fn close(&mut self, handle: Handle) -> Result<(), KernelError> {
        let _ = handle;
        Err(KernelError::Unimplemented)
    }
}

impl Default for HandleTable {
    fn default() -> Self {
        Self::new()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_mask_matches_the_accepted_range() {
        let mut mask = 0u64;
        for bit in PRIORITY_MIN..=PRIORITY_MAX {
            mask |= 1u64 << bit;
        }
        assert_eq!(mask, PRIORITY_MASK);
    }

    #[test]
    fn core_mask_covers_every_virtual_core() {
        assert_eq!(CORE_MASK, (1u64 << CORE_COUNT) - 1);
        assert_eq!(CoreId::new(5).unwrap().index(), 5);
        assert!(CoreId::new(6).is_none());
    }

    #[test]
    fn create_thread_core_argument() {
        assert!(CreateCore::from_create_arg(-4).is_none());
        assert!(CreateCore::from_create_arg(3).is_none());
        let negative = CreateCore::from_create_arg(-1).unwrap();
        assert_eq!(negative.initial_ideal(), CoreId::MAIN);
        assert_eq!(negative.initial_affinity().bits(), 0b111);
        let ideal = CreateCore::from_create_arg(2).unwrap();
        assert_eq!(ideal.initial_ideal().index(), 2);
        assert!(ideal.initial_affinity().allows(CoreId::new(2).unwrap()));
        assert!(!ideal.initial_affinity().allows(CoreId::MAIN));
    }

    #[test]
    fn priority_bounds() {
        assert!(Priority::new(27).is_none());
        assert_eq!(Priority::new(28).unwrap().raw(), 28);
        assert_eq!(Priority::MAIN.raw(), 44);
        assert!(Priority::new(59).is_some());
        assert!(Priority::new(60).is_none());
    }
}
