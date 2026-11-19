//! Native lists for Zelda. Compilation owns address resolution and Vulkan encoding.
#![deny(unsafe_op_in_unsafe_fn)]
mod adapter;
mod allocation;
pub use adapter::GpuCaps;
mod commands;
mod context;
mod device;
mod footprint;
pub mod guest_layout;
mod hazards;
mod map;
mod presentation;
mod program;
pub use presentation::{
    PresentOutcome, PresentOverlay, PresentSample, PresentUnavailable, Presenter, WindowConfig,
};
mod readback;
pub use footprint::BufferAccess;
pub use readback::Readback;
mod surface;
mod texture;
mod timeline;
pub use ash::vk as abi;
pub use surface::{ColourFormat, Surface};
pub use texture::{TextureInfo, TextureUpload, TextureView, TextureViewInfo};

pub use allocation::Pool;
pub use commands::{Recorder, Recording};
pub use device::Device;
pub use program::Program;
pub use timeline::Submission;

use ash::vk;
#[derive(Debug)]
pub enum Error {
    Loader(String),
    NoDevice(&'static str),
    Vulkan(vk::Result),
    Address(u64),
    Invalid(&'static str),
    StaleMapping,
    WrongDevice,
}
impl From<vk::Result> for Error {
    fn from(result: vk::Result) -> Self {
        Self::Vulkan(result)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
