//! Discrete RADV device, submission, and presentation.
//!
//! An integrated GPU is not a stand-in. Opening a session fails unless a
//! discrete RADV device can present.

#![allow(unsafe_code)]

mod adapter;
mod buffer;
mod cooperative;
mod descriptor_heap;
mod device_fault;
mod fence;
mod game;
mod instance;
pub use instance::reserve_shader_disk_cache;
mod logical;
pub mod maintenance8;
mod memory;
mod native_graphics;
mod pipeline_cache;
mod pipeline_capture;
mod resource_identity;
mod shader_module;
mod shading_rate;

mod session;

pub use game::graphics;
pub use game::install_host_overlay_hooks;
pub use game::scene_runtime as scene;
pub use game::{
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
pub use game::{RecordedScene, SceneCamera, SceneOutput, SceneSettings};
pub use memory::{BlockLive, DeviceAllocator, GpuAllocation, Request as GpuRequest};
pub(crate) use session::Session;
