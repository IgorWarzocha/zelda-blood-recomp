//! Guest NVN objects and immutable command recordings. The host registers SDK procedures.

#![deny(unsafe_code)]

pub mod command;
pub mod native;
pub mod record;
pub mod recording;
mod texture_lifetime;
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
