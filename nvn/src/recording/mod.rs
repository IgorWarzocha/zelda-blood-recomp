//! Recording copies.
//!
//! [`table`] stores finished handles. [`lifetime`] retires a copy when its
//! control-memory byte is added again, unless a submit is still waiting on
//! replay. [`prepare`] chooses the bytes a submit replays. [`resolve`] reads
//! deferred operands after producer fences are visible.

mod actions;
mod blocks;
mod buffers;
pub(crate) use actions::{PreparationAction, RootTarget};
pub(crate) use buffers::{BufferBinding, buffer_binding};
mod io;
pub(crate) use blocks::{Commands, Launch, Step};
mod lifetime;
mod owned;
mod prepare;
mod registers;
mod resolve;
mod resources;
pub(crate) use registers::{Graphics as GraphicsRegisters, Registers, handle_slots};
pub use resources::texture_references;
mod table;

pub use io::SubmitIo;
pub use table::Recordings;
