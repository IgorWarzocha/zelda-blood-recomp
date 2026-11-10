//! Guest NVN entry points and recorded commands.
//!
//! Proc registration follows `nvn_procs.c`. Finished command handles follow
//! `nvn_api_cmd.c`, `nvn_api.h`, and `nvn_obj.h`: a copy lives until the game
//! adds its control memory again, and submit preparation reads deferred
//! operands only after the producer fences those operands depend on.
//!
//! Guest objects stay in guest memory. This crate names identities and the
//! host-side recording. It does not overlay the in-guest object layouts.
//! Texture storage layout is a separate owner.
//!
//! Registered submit, present, and finish calls reach the renderer for a
//! discrete Radeon RX 9070 XT on amdgpu. Integrated graphics are refused.
//! The one `unsafe` borrow is the guest register file in `entry::abi`.

#![deny(unsafe_code)]

pub mod command;
pub mod entry;
pub mod native;
pub mod record;
pub mod recording;
mod texture_lifetime;
pub use native::{
    CompletionResult, CompletionWork, CpuAccess, CpuAccessReservations, ReplayCompletion,
    ReplayEpoch, ReplayWork, ShutdownCompletion, ShutdownWork, VisibilityCompletion, VisibilityWork,
};

pub use command::{
    CONTROL_PER_RECORDING, CommandBuffer, MIN_COMMAND_MEMORY, MIN_CONTROL_MEMORY, MemoryKind,
    MemoryRequest,
};
pub use record::{
    Body, CommandHandle, Error as RecordError, GuestAddr, Op, SYNC_MAGIC, SyncState, WaitEvent,
    encoded_len,
};
pub use recording::{Recordings, SubmitIo};
