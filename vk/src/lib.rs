//! Discrete RADV device, retained NVN device loan, scene upscaling, and host presentation.

#![deny(unsafe_code)]

mod error;
mod gpu;
mod preparation;
pub use preparation::PreparationSurface;
#[allow(unsafe_code)]
pub mod timestamp_calibration;

pub use error::Error;
pub use gpu::graphics;
pub use gpu::install_host_overlay_hooks;
pub use gpu::maintenance8;
pub use gpu::reserve_shader_disk_cache;
pub use gpu::scene;
pub use gpu::{
    Completed, CompletionWaiter, DeviceAllocator, GameRenderer, GpuAllocation, GpuRequest,
    MAX_PRESENTS_IN_FLIGHT, PresentOutcome, PresentOverlay, PresentTimings, PresentUnavailable,
    Recorded, SceneSettings, SealedBatch, Submitted, SubmittedBatch,
};
