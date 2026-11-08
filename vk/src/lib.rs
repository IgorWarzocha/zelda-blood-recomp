//! Vulkan replay, command recording, and completion.
//!
//! Guest tickets and physical fences are different values. A queue stopped on
//! an event, and a channel waiting on a GPU-written command list, leave the
//! others free to record.

#![forbid(unsafe_code)]

mod backend;
mod channel;
mod completion;
mod error;
mod event;
mod ids;
mod image;
mod record;
mod replay;

pub use backend::{Backend, BackendPhase, ShutdownStep};
pub use channel::Scheduler;
pub use completion::{Effect, Ran, Timeline};
pub use error::Error;
pub use event::{satisfied, SignalMode, WaitMode};
pub use ids::{CompletionFence, GuestTicket};
pub use image::{
    create_image, resolve_view, DeviceCaps, Image, ImageFlags, ImageKind, ResolvedView, ViewRequest,
    ViewType, ViewUse,
};
pub use record::{Call, EndOwner, Executed, Place, Recorder};
pub use replay::{ReplayOp, ReplayPhase, Submission, UNIFORM_BUDGET};

#[cfg(test)]
mod tests;
