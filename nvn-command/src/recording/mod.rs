//! Published command blocks retain their operands through physical retirement.
mod actions;
pub(crate) mod blocks;
mod buffers;
pub(crate) mod encoder;
pub use actions::{PreparationAction, RootTarget};
pub use blocks::{Commands, Launch, Step};
pub use buffers::{BufferBinding, buffer_binding};
mod lifetime;
mod owned;
mod registers;
mod resources;
pub use registers::{Graphics as GraphicsRegisters, RegisterError, Registers, handle_slots};
pub use resources::texture_references;
mod table;

pub use table::Recordings;
