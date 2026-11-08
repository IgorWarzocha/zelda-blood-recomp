//! Supervisor-call numbers from `kernel.c` and `svc.c`.
//!
//! [`dispatch`] does not run a call. [`classify`] records who owns each
//! immediate the entry already names.

use crate::id::KernelError;

/// Where an immediate is implemented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvcOwner {
    /// `kern_svc` handles it.
    Kernel,
    /// `svc.c` passes it to `ipc_svc`.
    Ipc,
    /// `svc.c` passes it to memory.
    Memory,
    /// `svc.c` handles it in the entry: process exit, Break, debug text, GetInfo.
    Entry,
    /// `svc.c` names it and stops.
    Unimplemented,
}

/// Guest registers the SVC path reads and writes. The rest of `Cpu` stays with the ABI crate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Registers {
    pub x: [u64; 31],
    pub pc: u64,
}

/// What a finished dispatch would report. No call returns this yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvcHandled {
    Kernel,
    Routed(SvcOwner),
}

/// Immediates named by `kern_svc` and `svc.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Svc {
    SetHeapSize = 0x01,
    SetMemoryPermission = 0x02,
    SetMemoryAttribute = 0x03,
    MapMemory = 0x04,
    UnmapMemory = 0x05,
    QueryMemory = 0x06,
    ExitProcess = 0x07,
    CreateThread = 0x08,
    StartThread = 0x09,
    ExitThread = 0x0A,
    SleepThread = 0x0B,
    GetThreadPriority = 0x0C,
    SetThreadPriority = 0x0D,
    GetThreadCoreMask = 0x0E,
    SetThreadCoreMask = 0x0F,
    GetCurrentProcessorNumber = 0x10,
    SignalEvent = 0x11,
    ClearEvent = 0x12,
    MapSharedMemory = 0x13,
    UnmapSharedMemory = 0x14,
    CreateTransferMemory = 0x15,
    CloseHandle = 0x16,
    ResetSignal = 0x17,
    WaitSynchronization = 0x18,
    CancelSynchronization = 0x19,
    ArbitrateLock = 0x1A,
    ArbitrateUnlock = 0x1B,
    WaitProcessWideKeyAtomic = 0x1C,
    SignalProcessWideKey = 0x1D,
    ConnectToNamedPort = 0x1F,
    SendSyncRequest = 0x21,
    SendSyncRequestWithUserBuffer = 0x22,
    SendAsyncRequestWithUserBuffer = 0x23,
    GetThreadId = 0x25,
    Break = 0x26,
    OutputDebugString = 0x27,
    ReturnFromException = 0x28,
    GetInfo = 0x29,
    FlushEntireDataCache = 0x2A,
    MapPhysicalMemory = 0x2C,
    UnmapPhysicalMemory = 0x2D,
    GetLastThreadInfo = 0x2F,
    SetThreadActivity = 0x32,
    GetThreadContext3 = 0x33,
    WaitForAddress = 0x34,
    SignalToAddress = 0x35,
    SynchronizePreemptionState = 0x36,
    CreateSession = 0x40,
    AcceptSession = 0x41,
    ReplyAndReceive = 0x43,
    ReplyAndReceiveWithUserBuffer = 0x44,
    CreateEvent = 0x45,
    MapPhysicalMemoryUnsafe = 0x48,
    UnmapPhysicalMemoryUnsafe = 0x49,
    CreateCodeMemory = 0x4B,
    CreateSharedMemory = 0x50,
    MapTransferMemory = 0x51,
    UnmapTransferMemory = 0x52,
    CreatePort = 0x70,
    ConnectToPort = 0x72,
}

const ALL: &[Svc] = &[
    Svc::SetHeapSize,
    Svc::SetMemoryPermission,
    Svc::SetMemoryAttribute,
    Svc::MapMemory,
    Svc::UnmapMemory,
    Svc::QueryMemory,
    Svc::ExitProcess,
    Svc::CreateThread,
    Svc::StartThread,
    Svc::ExitThread,
    Svc::SleepThread,
    Svc::GetThreadPriority,
    Svc::SetThreadPriority,
    Svc::GetThreadCoreMask,
    Svc::SetThreadCoreMask,
    Svc::GetCurrentProcessorNumber,
    Svc::SignalEvent,
    Svc::ClearEvent,
    Svc::MapSharedMemory,
    Svc::UnmapSharedMemory,
    Svc::CreateTransferMemory,
    Svc::CloseHandle,
    Svc::ResetSignal,
    Svc::WaitSynchronization,
    Svc::CancelSynchronization,
    Svc::ArbitrateLock,
    Svc::ArbitrateUnlock,
    Svc::WaitProcessWideKeyAtomic,
    Svc::SignalProcessWideKey,
    Svc::ConnectToNamedPort,
    Svc::SendSyncRequest,
    Svc::SendSyncRequestWithUserBuffer,
    Svc::SendAsyncRequestWithUserBuffer,
    Svc::GetThreadId,
    Svc::Break,
    Svc::OutputDebugString,
    Svc::ReturnFromException,
    Svc::GetInfo,
    Svc::FlushEntireDataCache,
    Svc::MapPhysicalMemory,
    Svc::UnmapPhysicalMemory,
    Svc::GetLastThreadInfo,
    Svc::SetThreadActivity,
    Svc::GetThreadContext3,
    Svc::WaitForAddress,
    Svc::SignalToAddress,
    Svc::SynchronizePreemptionState,
    Svc::CreateSession,
    Svc::AcceptSession,
    Svc::ReplyAndReceive,
    Svc::ReplyAndReceiveWithUserBuffer,
    Svc::CreateEvent,
    Svc::MapPhysicalMemoryUnsafe,
    Svc::UnmapPhysicalMemoryUnsafe,
    Svc::CreateCodeMemory,
    Svc::CreateSharedMemory,
    Svc::MapTransferMemory,
    Svc::UnmapTransferMemory,
    Svc::CreatePort,
    Svc::ConnectToPort,
];

impl Svc {
    pub const fn imm(self) -> u32 {
        self as u32
    }

    pub const fn owner(self) -> SvcOwner {
        use Svc::*;
        match self {
            CreateThread
            | StartThread
            | ExitThread
            | SleepThread
            | GetThreadPriority
            | SetThreadPriority
            | GetThreadCoreMask
            | SetThreadCoreMask
            | GetCurrentProcessorNumber
            | SignalEvent
            | ClearEvent
            | CloseHandle
            | ResetSignal
            | WaitSynchronization
            | CancelSynchronization
            | ArbitrateLock
            | ArbitrateUnlock
            | WaitProcessWideKeyAtomic
            | SignalProcessWideKey
            | GetThreadId
            | WaitForAddress
            | SignalToAddress
            | SynchronizePreemptionState
            | CreateEvent => SvcOwner::Kernel,
            CreateTransferMemory
            | ConnectToNamedPort
            | SendSyncRequest
            | SendSyncRequestWithUserBuffer => SvcOwner::Ipc,
            SetHeapSize | SetMemoryPermission | SetMemoryAttribute | MapMemory | UnmapMemory
            | QueryMemory | MapPhysicalMemory | UnmapPhysicalMemory => SvcOwner::Memory,
            ExitProcess | Break | OutputDebugString | GetInfo => SvcOwner::Entry,
            MapSharedMemory
            | UnmapSharedMemory
            | SendAsyncRequestWithUserBuffer
            | ReturnFromException
            | FlushEntireDataCache
            | GetLastThreadInfo
            | SetThreadActivity
            | GetThreadContext3
            | CreateSession
            | AcceptSession
            | ReplyAndReceive
            | ReplyAndReceiveWithUserBuffer
            | MapPhysicalMemoryUnsafe
            | UnmapPhysicalMemoryUnsafe
            | CreateCodeMemory
            | CreateSharedMemory
            | MapTransferMemory
            | UnmapTransferMemory
            | CreatePort
            | ConnectToPort => SvcOwner::Unimplemented,
        }
    }
}

/// GetInfo ids `svc.c` answers. Id 23 has no name in that switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum GetInfoId {
    CoreMask = 0,
    PriorityMask = 1,
    DebuggerAttached = 8,
    IdleTickCount = 10,
    RandomEntropy = 11,
    ProgramId = 18,
    UserExceptionContext = 20,
    Id23 = 23,
    RemoteRegionAddress = 29,
    RemoteRegionSize = 30,
    RemoteMemoryUsage = 31,
    RemoteMemoryPeak = 32,
    ProcessPageSize = 33,
}

pub fn known() -> &'static [Svc] {
    ALL
}

pub fn classify(imm: u32) -> Option<Svc> {
    ALL.iter().copied().find(|svc| svc.imm() == imm)
}

pub fn dispatch(imm: u32, regs: &mut Registers) -> Result<SvcHandled, KernelError> {
    let _ = (imm, regs);
    Err(KernelError::Unimplemented)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_immediate_is_unique_and_classified() {
        let mut seen = Vec::new();
        for svc in known() {
            let imm = svc.imm();
            assert!(!seen.contains(&imm), "duplicate {imm:#x}");
            seen.push(imm);
            assert_eq!(classify(imm), Some(*svc));
        }
        assert!(classify(0x1E).is_none());
    }

    #[test]
    fn preemption_sync_belongs_to_the_kernel() {
        let svc = classify(0x36).unwrap();
        assert_eq!(svc, Svc::SynchronizePreemptionState);
        assert_eq!(svc.owner(), SvcOwner::Kernel);
    }

    #[test]
    fn routed_calls_keep_their_owners() {
        assert_eq!(Svc::CreateTransferMemory.owner(), SvcOwner::Ipc);
        assert_eq!(Svc::SendSyncRequest.owner(), SvcOwner::Ipc);
        assert_eq!(Svc::QueryMemory.owner(), SvcOwner::Memory);
        assert_eq!(Svc::ExitProcess.owner(), SvcOwner::Entry);
        assert_eq!(Svc::MapSharedMemory.owner(), SvcOwner::Unimplemented);
    }
}
