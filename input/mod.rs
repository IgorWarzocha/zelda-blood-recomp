//! Host input and the SDL game window.
//!
//! - [`map`] — key, mouse, and gamepad bindings
//! - [`keyboard`] — SDL keyboard, mouse, and cursor
//! - [`sample`] — one Switch pad merged from those sources
//! - [`motion`] — six-axis fusion
//! - [`window`] — SDL window thread and Vulkan surface
//! - [`text`] — software-keyboard front end
//!
//! Menu drawing belongs to the player crate. The swapchain stays with its
//! presenter. `totk.ini` belongs to the settings crate. [`set_live`] mirrors one
//! live change so the open window can follow it.

mod clock;
mod envset;
mod hold;
pub mod keyboard;
pub mod map;
pub mod motion;
pub mod sample;
mod script;
pub mod sdk;
pub mod text;
mod view;
mod wake;
pub mod window;

pub use envset::set as set_live;

/// Current focus policy, including the player's live profile/menu override.
pub fn assume_focus() -> bool {
    envset::boolean("ASSUME_FOCUS")
}
pub use keyboard::{CursorHold, HostEvent, KeyboardMouse, MouseButton, MouseCounts, Scancode};
pub use map::{
    Action, BINDING_MAX, ChordLatch, InputMap, KEY_COUNT, KeyBinding, KeyId, NpadButtons,
    PAD_BINDING_MAX, PAD_COUNT, PAD_LAYOUT_COUNT, PadBinding, PadFaceLabel, PadId, PadLayout,
    Stick, StickSide,
};
pub use motion::{MotionFusion, MotionState, RING_LEN, STALE_NS, SwitchAxes};
pub use sample::{Capture, NpadSample, PadRead, Rumble, SampleGate, Sampler, rumble_motor};
pub use text::{DisabledKeys, PROMPT_LIMIT, TEXT_LIMIT, TextEntry, TextRequest};
pub use window::{
    ClientSize, Focus, GameWindow, GraphicsPtr, PixelDensity, Presenter, ProbeClick, WindowEvent,
    set_tick,
};
