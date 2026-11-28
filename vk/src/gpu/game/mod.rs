//! Discrete RADV device owner, retained NVN loan, scene upscaling, and host presentation.
mod buffer_pool;
mod causal_trace;
mod dependencies;
pub mod graphics;
mod lifetime;
mod memory_budget;
mod open;
mod present;
mod recording;
mod scene;
mod submission;
mod upload_arena;

pub use present::{
    MAX_PRESENTS_IN_FLIGHT, PresentOutcome, PresentUnavailable, install_host_overlay_hooks,
};
pub use recording::{Recorded, SubmittedBatch};
pub use scene::SceneSettings;
pub use scene::shared as scene_runtime;
pub use submission::{Completed, CompletionWaiter, SealedBatch, Submitted};

use super::{adapter, fence::Timeline, instance::Loaded, logical::Logical};
use ash::vk;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct PresentOverlay {
    pub width: u32,
    pub height: u32,
    /// Immutable RGBA8 version; cloning a handoff never copies its pixels.
    pub rgba: Arc<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PresentTimings {
    pub acquire_ns: u64,
    pub present_ns: u64,
    /// Driver estimates for this process's device-local heaps, not residency.
    /// None when VK_EXT_memory_budget is unavailable.
    pub vram_usage_budget: Option<[u64; 2]>,
    /// Completed GPU timeline span of guest work, not GPU busy time.
    pub gpu_frame_ns: Option<u64>,
}

pub struct GameRenderer {
    loaded: Arc<Loaded>,
    adapter: adapter::Adapter,
    logical: Arc<Logical>,
    command_pool: vk::CommandPool,
    queue: vk::Queue,
    timeline: Arc<Timeline>,
    memory_budget: memory_budget::Samples,
    lifetime: Arc<submission::DeviceLifetime>,
    graphics: graphics::Graphics,
    surface: vk::SurfaceKHR,
    /// Startup factory, called again after `VK_ERROR_SURFACE_LOST_KHR`.
    /// The host posts SDL surface creation to the video thread.
    surface_factory: Box<dyn Fn(u64) -> u64 + Send>,
    /// Vulkan has reported a lost window surface. A surface that was never
    /// created stays `Error::Surface`.
    surface_lost: bool,
    next_surface_attempt: Option<std::time::Instant>,
    surface_loss_logs: u8,
    submissions: submission::Submissions,
    dependencies: dependencies::Dependencies,
    host_presenter: Option<present::HostPresenter>,
    external_dependency: Option<(Arc<Timeline>, u64)>,
}

impl GameRenderer {
    pub fn retain_until_complete<T: Send + 'static>(&mut self, value: T) {
        self.defer_release(move |_| drop(value));
    }
}
