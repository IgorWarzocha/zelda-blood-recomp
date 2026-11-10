//! Host command buffer.
//!
//! [`buffer`] opens and closes a recording. [`memory`] accounts for the
//! command and control memory the game adds. [`push`] and [`bind`] append the
//! commands whose hardware size is not the record's own size.

mod bind;
mod buffer;
mod inline;
mod memory;
mod mode;
mod push;

pub use buffer::CommandBuffer;
pub use memory::{
    CONTROL_PER_RECORDING, MIN_COMMAND_MEMORY, MIN_CONTROL_MEMORY, MemoryKind, MemoryRequest,
};
