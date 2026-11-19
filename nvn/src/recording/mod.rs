//! Published command blocks retain their operands through physical retirement.
mod actions;
pub(crate) mod blocks;
mod buffers;
pub(crate) use actions::{PreparationAction, RootTarget};
pub(crate) use blocks::{Commands, Launch, Step};
pub(crate) use buffers::{BufferBinding, buffer_binding};
mod lifetime;
mod owned;
mod registers;
mod resources;
pub(crate) use registers::{Graphics as GraphicsRegisters, Registers, handle_slots};
pub use resources::texture_references;
mod table;

pub use table::Recordings;
