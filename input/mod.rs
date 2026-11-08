//! Host input and the SDL game window.
//!
//! - [`map`] — key, mouse, and gamepad bindings
//! - [`keyboard`] — SDL keyboard, mouse, and cursor
//! - [`sample`] — one Switch pad merged from those sources
//! - [`motion`] — six-axis fusion
//! - [`window`] — SDL window thread and Vulkan surface
//! - [`text`] — software-keyboard front end
//!
//! Menu drawing and the Vulkan swapchain belong to their own owners.
//! Settings come from the environment (`DKB_` over `TOTK_`) until the settings
//! crate can supply `totk.ini`.

mod clock;
mod envset;
mod hold;
pub mod keyboard;
pub mod map;
pub mod motion;
pub mod sample;
mod script;
pub mod text;
mod view;
mod wake;
pub mod window;

pub use keyboard::{CursorHold, HostEvent, KeyboardMouse, MouseButton, MouseCounts, Scancode};
pub use map::{
    Action, ChordLatch, InputMap, KeyBinding, KeyId, NpadButtons, PadBinding, PadFaceLabel, PadId,
    PadLayout, Stick, StickSide, BINDING_MAX, KEY_COUNT, PAD_BINDING_MAX, PAD_COUNT, PAD_LAYOUT_COUNT,
};
pub use motion::{MotionFusion, MotionState, SwitchAxes, RING_LEN, STALE_NS};
pub use sample::{rumble_motor, Capture, NpadSample, PadRead, Rumble, SampleGate, Sampler};
pub use text::{DisabledKeys, TextEntry, TextRequest, PROMPT_LIMIT, TEXT_LIMIT};
pub use window::{ClientSize, Focus, GameWindow, GraphicsPtr, PixelDensity, Presenter, ProbeClick, WindowEvent};
