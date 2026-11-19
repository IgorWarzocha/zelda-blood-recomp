//! Guest NVN objects and immutable command recordings. The host registers SDK procedures.

#![deny(unsafe_code)]

use nvn_command::texture_lifetime;
pub use nvn_command::{command, record, recording};
pub mod native;
pub use native::{
    CompletionResult, CompletionWork, CpuAccess, CpuAccessReservations, ReplayCompletion,
    ReplayEpoch, ReplayWork, ShutdownCompletion, ShutdownWork, VisibilityCompletion,
    VisibilityWork,
};

pub use command::{
    CONTROL_PER_RECORDING, CommandBuffer, MIN_COMMAND_MEMORY, MIN_CONTROL_MEMORY, MemoryKind,
    MemoryRequest,
};
pub use record::{
    Body, CommandHandle, Error as RecordError, GuestAddr, Op, SYNC_MAGIC, SyncState, WaitEvent,
    encoded_len,
};
pub use recording::Recordings;
