//! FidelityFX Super Resolution 4.1.1 INT8, carried from `runtime/vk_fsr411.cpp`.
//!
//! [`Upscaler::from_device`] attaches to an enabled renderer device;
//! [`Upscaler::open`] creates a standalone discrete AMD device. Both validate
//! actual FSR prerequisites, and neither submits or presents frames.
//! Pass shaders and `initializer.bin` are loaded from the asset directory
//! (`t1080_m0`, `t1080_m1`, `t2160_m0`, `t2160_m1`). Those captured weights are
//! not distributed with this crate.

mod assets;
mod constants;
mod device;
mod error;
mod facts;
pub mod features;
mod passes;
mod record;
mod reflect;
mod scene;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod sdk;
mod temporal;

pub use assets::{asset_set, load};
pub use device::{ComputeObserver, Upscaler};
pub use error::Error;
pub use facts::{Facts, REQUIRED, missing};
pub use passes::PASSES;
pub use passes::dispatch_groups;
pub use record::{Frame, View};
pub use scene::{Camera, camera_cut, inverse_clip, jitter, validate};
pub use temporal::GpuTemporal;

/// What the desktop asks [`Upscaler::open`] to build. No device is created here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub assets: std::path::PathBuf,
    pub ultra_performance: bool,
    pub output_width: u32,
    pub output_height: u32,
}
