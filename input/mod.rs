//! Host input and the SDL game window.
//!
//! - [`map`] — window-free key, mouse, and gamepad bindings
//! - [`keyboard`] — SDL keyboard, mouse, and cursor
//! - [`sample`] — one Switch pad merged from those sources and the gamepad
//! - [`motion`] — six-axis fusion fed by the gamepad sensor thread
//! - [`window`] — SDL window thread, event loop, and Vulkan surface seam
//! - [`text`] — software-keyboard front end
//!
//! Menu drawing and the Vulkan swapchain belong to their own owners.
//! Function bodies are stubs.

pub mod keyboard;
pub mod map;
pub mod motion;
pub mod sample;
pub mod text;
pub mod window;

pub use keyboard::{CursorHold, HostEvent, KeyboardMouse, MouseButton, MouseCounts, Scancode};
pub use map::{
    Action, ChordLatch, InputMap, KeyBinding, KeyId, NpadButtons, PadBinding, PadFaceLabel, PadId,
    PadLayout, Stick, StickSide, BINDING_MAX, KEY_COUNT, PAD_BINDING_MAX, PAD_COUNT,
    PAD_LAYOUT_COUNT,
};
pub use motion::{MotionFusion, MotionState, SwitchAxes, RING_LEN, STALE_NS};
pub use sample::{Capture, NpadSample, PadRead, Rumble, SampleGate, Sampler};
pub use text::{DisabledKeys, TextEntry, TextRequest, PROMPT_LIMIT, TEXT_LIMIT};
pub use window::{
    ClientSize, Focus, GameWindow, GraphicsPtr, PixelDensity, ProbeClick, WindowEvent,
};

#[track_caller]
pub(crate) fn pending(owner: &'static str) -> ! {
    unimplemented!("input scaffold: {} is not implemented", owner)
}
