//! Native lists for Zelda. Compilation owns address resolution and Vulkan encoding.
#![deny(unsafe_op_in_unsafe_fn)]
mod allocation;
mod commands;
mod context;
mod device;
mod hazards;
mod map;
mod program;
mod surface;
pub use surface::{ColourFormat, Surface};

pub use allocation::Pool;
pub use commands::Recorder;
pub use device::{Device, Submission};
pub use program::Program;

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
