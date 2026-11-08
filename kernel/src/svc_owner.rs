//! Which subsystem owns each supervisor-call immediate.

use crate::svc::{Svc, SvcOwner};

impl Svc {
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
