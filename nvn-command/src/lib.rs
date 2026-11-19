//! Compile guest command buffers without a Vulkan device or access to guest memory.
#![forbid(unsafe_code)]

pub mod command;
pub mod record;
pub mod recording;
pub mod texture_lifetime;
pub use record::Error as RecordError;
