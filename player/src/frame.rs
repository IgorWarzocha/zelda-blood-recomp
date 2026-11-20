//! A frame is counted only after the renderer completes and presents it.

use std::path::PathBuf;

/// Actual decoder lifecycle, not inferred from a lack of delivered pictures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MovieState {
    Active,
    Draining,
    Stopped,
    Ended,
    Closed,
}

/// Tightly packed window-size RGBA8, with straight (not premultiplied) alpha.
pub struct OverlayFrame {
    pub width: u32,
    pub height: u32,
    /// Immutable painted version shared by all presentation consumers.
    pub rgba: std::sync::Arc<Vec<u8>>,
}

/// Measured by the actual renderer, never by the SDL event-loop tick.
pub struct PresentSample {
    pub now_ns: u64,
    pub acquire_ns: u64,
    pub present_ns: u64,
    /// Device-local heap usage/budget estimates from VK_EXT_memory_budget.
    pub vram_usage_budget: Option<[u64; 2]>,
    pub legacy: Option<LegacyPresent>,
}

pub struct LegacyPresent {
    pub replay_ns: u64,
    pub gpu_ns: u64,
    pub native_pipelines: Option<[u64; 2]>,
    pub preparation_capture_only: bool,
    pub gpu_frame_ns: Option<u64>,
}

/// Cumulative counters from the retained NVN device, independent of WSI.
pub struct NativeWork {
    pub ops: u64,
    pub programs: u64,
    pub submitted: u64,
    pub completed: u64,
}

#[derive(Clone, Debug)]
pub enum Error {
    Audio(audio::Error),
    Settings(cfg::Error),
    Storage { path: PathBuf, detail: String },
    AlreadyInstalled,
    NotInstalled,
    Poisoned,
    Dimensions,
    Clock,
    FsrUnavailable { assets: PathBuf },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Audio(error) => write!(f, "audio: {error}"),
            Self::Settings(error) => write!(f, "settings: {error}"),
            Self::Storage { path, detail } => write!(f, "{}: {detail}", path.display()),
            Self::AlreadyInstalled => f.write_str("player session is already installed"),
            Self::NotInstalled => f.write_str("player session is not installed"),
            Self::Poisoned => f.write_str("player session lock poisoned"),
            Self::Dimensions => f.write_str("player overlay dimensions exceed host limits"),
            Self::Clock => f.write_str("present completion timestamps are not monotonic"),
            Self::FsrUnavailable { assets } => write!(
                f,
                "FSR 4.1.1 requires a configured native scene consumer (assets {}); restart with FSR411_PRESET=off to run without it",
                assets.display()
            ),
        }
    }
}

impl std::error::Error for Error {}
impl From<cfg::Error> for Error {
    fn from(error: cfg::Error) -> Self {
        Self::Settings(error)
    }
}
