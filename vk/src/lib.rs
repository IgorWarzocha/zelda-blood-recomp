//! Vulkan replay, command recording, and discrete RADV submission.
//!
//! Guest tickets and physical fences are different values. A queue stopped on
//! an event, and a channel waiting on a GPU-written command list, leave the
//! others free to record. Draws, dispatches, fences, and presentation run on a
//! discrete RADV device when one is open.

#![deny(unsafe_code)]

mod backend;
mod channel;
mod completion;
mod error;
mod event;
mod gpu;
mod ids;
mod image;
mod preparation;
pub use preparation::PreparationSurface;
mod record;
mod replay;
#[allow(unsafe_code)]
pub mod timestamp_calibration;

pub use backend::{Backend, BackendPhase, ShutdownStep};
pub use channel::Scheduler;
pub use completion::{Effect, Ran, Timeline};
pub use error::Error;
pub use event::{SignalMode, WaitMode, satisfied};
pub use gpu::graphics;
pub use gpu::install_host_overlay_hooks;
pub use gpu::maintenance8;
pub use gpu::reserve_shader_disk_cache;
pub use gpu::scene;
pub use gpu::{BlockLive, DeviceAllocator, GpuAllocation, GpuRequest};
pub use gpu::{
    BufferBinding, BufferPublication, BufferReadback, BufferReadbackCookie,
    BufferReadbackCookieFacts, BufferReadbackEvidence, BufferReadbackSourceFacts,
    BufferReadbackTicket, BufferUpload, Completed, CompletionWaiter, ComputeBinding,
    ComputeBindingKind, ComputeCaps, CounterClock, CounterCommand, CounterResult, GameRenderer,
    MAX_PRESENTS_IN_FLIGHT, NATIVE_ROOT_BYTES, NativeBufferUse, NativeCapabilities,
    NativeComputeJob, NativeComputePreparation, NativeComputePreparationSession,
    NativePipelineOptions, NativePreparationPermit, NativePreparationProgress, NativeRoots,
    NativeStageSpecialization, PresentOutcome, PresentOverlay, PresentTimings, PresentUnavailable,
    Recorded, RecordedBufferReadback, RecordedCounters, SealedBatch, Submitted, SubmittedBatch,
    SubmittedCounters, anchor_gpu_operation_profile,
};
pub use gpu::{RecordedScene, SceneCamera, SceneOutput, SceneSettings};
pub use ids::{CompletionFence, GuestTicket};
pub use image::{
    DeviceCaps, Image, ImageFlags, ImageKind, ResolvedView, ViewRequest, ViewType, ViewUse,
    create_image, resolve_view,
};
pub use record::{Call, EndOwner, Executed, Place, Recorder};
pub use replay::{ReplayOp, ReplayPhase, Submission, UNIFORM_BUDGET};
