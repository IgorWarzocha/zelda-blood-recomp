//! Player-facing tools on the real settings, input, and frame-timing crates.
//!
//! The SDL thread samples controls. The native renderer consumes straight-alpha
//! overlay pixels and reports completed presents with measured waits. Settings
//! and performance logs belong to the explicitly supplied isolated profile.

mod frame;
mod install;
mod log;
mod menu;
mod overlay;
pub mod preparation;
mod runtime;
mod session;

pub use frame::{Error, LegacyPresent, MovieState, NativeWork, OverlayFrame, PresentSample};
pub use install::install;
pub use runtime::register_native_work;
pub use runtime::register_scene_consumer;
pub use runtime::{movie_picture, movie_state, prepare_frame, presented, validate_consumer};
pub use session::Session;

pub use menu::Menu;
