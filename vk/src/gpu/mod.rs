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
mod shader_module;
mod shading_rate;

pub use game::SceneSettings;
pub use game::graphics;
pub use game::install_host_overlay_hooks;
pub use game::scene_runtime as scene;
pub use game::{
    Completed, CompletionWaiter, GameRenderer, MAX_PRESENTS_IN_FLIGHT, PresentOutcome,
    PresentOverlay, PresentTimings, PresentUnavailable, Recorded, SealedBatch, Submitted,
    SubmittedBatch,
};
pub use memory::{DeviceAllocator, GpuAllocation, Request as GpuRequest};
