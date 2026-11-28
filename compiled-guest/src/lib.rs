//! Executes generated guest code, not the former C host runtime.
//!
//! Loads the guest image and provides host callbacks. The separate guest
//! bridge owns execution frames and nonlocal jumps.

mod abi;
mod callback;
mod dispatch;
mod fiber;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod hot_text;
#[allow(dead_code)] // Also consumed by the guest image builder and dispatch object.
mod image_abi;
mod lease_service;
mod library;
mod observation_abi;
mod original_observer;
mod patches;
mod pauth;
mod recorder_service;

pub use callback::{CallbackError, CpuCounters, Event, Host, IntegerServices};
pub use fiber::{FiberTarget, NativeFiber, Reservation};
pub use image_abi::ImagePatch;
pub use lease_service::{LeaseService, ServiceLease};
pub use library::{FileHash, Module, NativeGuest};
pub use original_observer::OriginalCallObserver;
pub use patches::{PatchSet, PatchTable, SceneParameters};
pub use pauth::pacga;
pub use recorder_service::{HostCallSlot, RecorderReceipt, RecorderResult, RecorderService};

/// A returned guest stop is distinct from an unsupported operation or fault.
#[derive(Debug)]
pub enum RunError {
    Load(String),
    Stopped(u32),
    Fault { pc: u64, detail: String },
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load(detail) => write!(f, "compiled guest: {detail}"),
            Self::Stopped(code) => write!(f, "compiled guest stopped ({code:#x})"),
            Self::Fault { pc, detail } => write!(f, "compiled guest at {pc:#x}: {detail}"),
        }
    }
}

impl std::error::Error for RunError {}
