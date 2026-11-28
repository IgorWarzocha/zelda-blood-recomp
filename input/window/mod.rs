//! SDL game window and its thread.
//!
//! Video calls run on the thread that initialised video. The swapchain stays
//! with the presenter. Keyboard and mouse events go to [`crate::keyboard`] first.

mod api;
mod close;
mod frame;
mod hooks;
mod loading;
mod log;
pub(crate) mod pad;
mod pad_devices;
pub(crate) mod pad_read;
pub(crate) mod pad_scan;
mod probe;
mod slot;
mod steam_pads;
mod surface;
mod switch_rumble;
mod thread;
mod types;
mod virtual_pad;

pub use api::GameWindow;
pub use hooks::{Presenter, set_tick};
pub use types::{ClientSize, Focus, GraphicsPtr, PixelDensity, ProbeClick, WindowEvent};
pub(crate) use thread::wake;
