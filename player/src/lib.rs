//! Player-facing tools on the real settings, input, and frame-timing crates.
//!
//! [`install`] registers the window-thread tick. That tick reads the keyboard,
//! mouse, and gamepad and draws the menu into a CPU buffer. It does not present
//! a swapchain image and it does not open the FSR device. [`Session::presented`]
//! is the present-path hook the Radeon desktop calls; FSR 4.1.1 device setup is
//! [`fsr::Upscaler::open`].

mod install;
mod log;
mod menu;
mod overlay;
mod session;

pub use fsr::{REQUIRED, Request, Upscaler};
pub use install::install;
pub use session::{Session, fsr_request, pixels, presented};

pub use menu::Menu;
