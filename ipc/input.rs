//! Input host overrides from `runtime/ov_input.c`.
//!
//! `nn::hid` pad, mouse, keyboard, vibration, six-axis, and touch state.
//! Layout sizes match the C static assertions. No controller is connected
//! in this scaffold.

pub const SOURCES: &[&str] = &["runtime/ov_input.c"];

pub const STYLE_FULL_KEY: u32 = 1;
pub const STYLE_HANDHELD: u32 = 2;
pub const ATTR_CONNECTED: u32 = 1;
/// Npad id the C override uses for the handheld controller.
pub const HANDHELD_PAD_ID: u32 = 0x20;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NpadState {
    pub sampling: i64,
    pub buttons: u64,
    pub lx: i32,
    pub ly: i32,
    pub rx: i32,
    pub ry: i32,
    pub attributes: u32,
    pub pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseState {
    pub sampling: i64,
    pub x: i32,
    pub y: i32,
    pub dx: i32,
    pub dy: i32,
    pub wx: i32,
    pub wy: i32,
    pub buttons: u32,
    pub attributes: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyboardState {
    pub sampling: i64,
    pub modifiers: u32,
    pub attributes: u32,
    pub keys: [u64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControllerSupportResult {
    pub players: i8,
    pub pad: [u8; 3],
    pub selected: u32,
}

const _: () = {
    assert!(std::mem::size_of::<NpadState>() == 40);
    assert!(std::mem::size_of::<MouseState>() == 40);
    assert!(std::mem::size_of::<KeyboardState>() == 48);
    assert!(std::mem::size_of::<ControllerSupportResult>() == 8);
};

pub fn install() -> Result<(), crate::Error> {
    Err(crate::Error::Unimplemented)
}
