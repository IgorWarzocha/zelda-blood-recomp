//! Host-side command recordings.
//!
//! A command handle addresses one finished copy: `Begin`, body records, `End`.
//! Called recordings are inlined, so a finished copy contains neither `Jump`
//! nor `Call`. A deferred operand is a guest source read at submit preparation.
//! Records in the copy are 8-byte aligned; `size` counts the header and payload.

mod bind;
mod body;
mod copy;
mod draw;
mod encode;
mod event;
mod id;
mod mode;
mod op;
mod render;

pub use bind::*;
pub use body::*;
pub use copy::*;
pub use draw::*;
pub use encode::*;
pub use event::*;
pub use id::*;
pub use mode::*;
pub use op::*;
pub use render::*;
