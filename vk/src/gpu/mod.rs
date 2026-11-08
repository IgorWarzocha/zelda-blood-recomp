//! Discrete RADV device, submission, and presentation.
//!
//! An integrated GPU is not a stand-in. Opening a session fails unless a
//! discrete RADV device can present.

#![allow(unsafe_code)]

mod adapter;
mod buffer;
mod dispatch;
mod draw;
mod execute;
mod fence;
mod frame;
mod images;
mod instance;
mod logical;
mod memory;
mod pipeline;
mod present;
mod shader;
mod surface;
mod swapchain;
mod sync;
mod target;
mod window;

mod session;

pub use present::Presented;
pub(crate) use session::Session;
