//! Window-free bindings from platform-neutral key and pad ids to Switch actions.
//!
//! The live table is plain data. Defaults, bind-line parsing, and stick shaping
//! stay stubs. The SDL scancode translation lives in [`super::keyboard`].
#![allow(dead_code, unused_variables)]

/// HidNpadButton bit numbers. Values 16..23 are stick directions keys can drive.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Action {
    A = 0,
    B = 1,
    X = 2,
    Y = 3,
    StickL = 4,
    StickR = 5,
    L = 6,
    R = 7,
    Zl = 8,
    Zr = 9,
    Plus = 10,
    Minus = 11,
    Left = 12,
    Up = 13,
    Right = 14,
    Down = 15,
    StickLLeft = 16,
    StickLUp = 17,
    StickLRight = 18,
    StickLDown = 19,
    StickRLeft = 20,
    StickRUp = 21,
    StickRRight = 22,
    StickRDown = 23,
}

impl Action {
    pub const COUNT: usize = 24;

    pub const fn is_stick_direction(self) -> bool {
        (self as u8) >= Self::StickLLeft as u8
    }

    pub const fn from_raw(raw: u8) -> Option<Self> {
        Some(match raw {
            0 => Self::A,
            1 => Self::B,
            2 => Self::X,
            3 => Self::Y,
            4 => Self::StickL,
            5 => Self::StickR,
            6 => Self::L,
            7 => Self::R,
            8 => Self::Zl,
            9 => Self::Zr,
            10 => Self::Plus,
            11 => Self::Minus,
            12 => Self::Left,
            13 => Self::Up,
            14 => Self::Right,
            15 => Self::Down,
            16 => Self::StickLLeft,
            17 => Self::StickLUp,
            18 => Self::StickLRight,
            19 => Self::StickLDown,
            20 => Self::StickRLeft,
            21 => Self::StickRUp,
            22 => Self::StickRRight,
            23 => Self::StickRDown,
            _ => return None,
        })
    }
}

/// Platform-neutral key or mouse button. Dense ids `0..KEY_COUNT`.
/// F1, F8, F10, F11, and Esc are not ids: they belong to the window, the menu, or the flight recorder.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct KeyId(u8);

impl KeyId {
    pub const NONE: Self = Self(0);
    pub const A: Self = Self(1);
    pub const B: Self = Self(2);
    pub const C: Self = Self(3);
    pub const D: Self = Self(4);
    pub const E: Self = Self(5);
    pub const F: Self = Self(6);
    pub const G: Self = Self(7);
    pub const H: Self = Self(8);
    pub const I: Self = Self(9);
    pub const J: Self = Self(10);
    pub const K: Self = Self(11);
    pub const L: Self = Self(12);
    pub const M: Self = Self(13);
    pub const N: Self = Self(14);
    pub const O: Self = Self(15);
    pub const P: Self = Self(16);
    pub const Q: Self = Self(17);
    pub const R: Self = Self(18);
    pub const S: Self = Self(19);
    pub const T: Self = Self(20);
    pub const U: Self = Self(21);
    pub const V: Self = Self(22);
    pub const W: Self = Self(23);
    pub const X: Self = Self(24);
    pub const Y: Self = Self(25);
    pub const Z: Self = Self(26);
    pub const N0: Self = Self(27);
    pub const N1: Self = Self(28);
    pub const N2: Self = Self(29);
    pub const N3: Self = Self(30);
    pub const N4: Self = Self(31);
    pub const N5: Self = Self(32);
    pub const N6: Self = Self(33);
    pub const N7: Self = Self(34);
    pub const N8: Self = Self(35);
    pub const N9: Self = Self(36);
    pub const SPACE: Self = Self(37);
    pub const TAB: Self = Self(38);
    pub const LSHIFT: Self = Self(39);
    pub const LCTRL: Self = Self(40);
    pub const UP: Self = Self(41);
    pub const DOWN: Self = Self(42);
    pub const LEFT: Self = Self(43);
    pub const RIGHT: Self = Self(44);
    pub const MOUSE_L: Self = Self(45);
    pub const MOUSE_R: Self = Self(46);
    pub const MOUSE_M: Self = Self(47);
    pub const MOUSE_X1: Self = Self(48);
    pub const MOUSE_X2: Self = Self(49);
    pub const ENTER: Self = Self(50);
    pub const BACKSPACE: Self = Self(51);
    pub const RSHIFT: Self = Self(52);
    pub const RCTRL: Self = Self(53);
    pub const LALT: Self = Self(54);
    pub const CAPSLOCK: Self = Self(55);
    pub const INSERT: Self = Self(56);
    pub const DELETE: Self = Self(57);
    pub const HOME: Self = Self(58);
    pub const END: Self = Self(59);
    pub const PAGEUP: Self = Self(60);
    pub const PAGEDOWN: Self = Self(61);
    pub const F2: Self = Self(62);
    pub const F3: Self = Self(63);
    pub const F4: Self = Self(64);
    pub const F5: Self = Self(65);
    pub const F6: Self = Self(66);
    pub const F7: Self = Self(67);
    pub const F9: Self = Self(68);
    pub const F12: Self = Self(69);
    pub const NUM0: Self = Self(70);
    pub const NUM1: Self = Self(71);
    pub const NUM2: Self = Self(72);
    pub const NUM3: Self = Self(73);
    pub const NUM4: Self = Self(74);
    pub const NUM5: Self = Self(75);
    pub const NUM6: Self = Self(76);
    pub const NUM7: Self = Self(77);
    pub const NUM8: Self = Self(78);
    pub const NUM9: Self = Self(79);
    pub const NUM_ADD: Self = Self(80);
    pub const NUM_SUB: Self = Self(81);
    pub const NUM_MUL: Self = Self(82);
    pub const NUM_DIV: Self = Self(83);
    pub const NUM_DECIMAL: Self = Self(84);
    pub const MINUS: Self = Self(85);
    pub const EQUALS: Self = Self(86);
    pub const LBRACKET: Self = Self(87);
    pub const RBRACKET: Self = Self(88);
    pub const SEMICOLON: Self = Self(89);
    pub const APOSTROPHE: Self = Self(90);
    pub const COMMA: Self = Self(91);
    pub const PERIOD: Self = Self(92);
    pub const SLASH: Self = Self(93);
    pub const BACKSLASH: Self = Self(94);
    pub const GRAVE: Self = Self(95);
    pub const COUNT: usize = 96;

    pub const fn from_raw(raw: u8) -> Option<Self> {
        if (raw as usize) < Self::COUNT {
            Some(Self(raw))
        } else {
            None
        }
    }

    pub const fn raw(self) -> u8 {
        self.0
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

pub const KEY_COUNT: usize = KeyId::COUNT;

/// Gamepad control by position, Nintendo layout as SDL names it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PadId(u8);

impl PadId {
    pub const NONE: Self = Self(0);
    pub const SOUTH: Self = Self(1);
    pub const EAST: Self = Self(2);
    pub const WEST: Self = Self(3);
    pub const NORTH: Self = Self(4);
    pub const LSTICK: Self = Self(5);
    pub const RSTICK: Self = Self(6);
    pub const L: Self = Self(7);
    pub const R: Self = Self(8);
    pub const START: Self = Self(9);
    pub const BACK: Self = Self(10);
    pub const DPAD_LEFT: Self = Self(11);
    pub const DPAD_UP: Self = Self(12);
    pub const DPAD_RIGHT: Self = Self(13);
    pub const DPAD_DOWN: Self = Self(14);
    pub const ZL: Self = Self(15);
    pub const ZR: Self = Self(16);
    pub const LPADDLE1: Self = Self(17);
    pub const RPADDLE1: Self = Self(18);
    pub const LPADDLE2: Self = Self(19);
    pub const RPADDLE2: Self = Self(20);
    pub const COUNT: usize = 21;

    pub const fn from_raw(raw: u8) -> Option<Self> {
        if (raw as usize) < Self::COUNT {
            Some(Self(raw))
        } else {
            None
        }
    }

    pub const fn raw(self) -> u8 {
        self.0
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }

    pub const fn is_face(self) -> bool {
        self.0 >= Self::SOUTH.0 && self.0 <= Self::NORTH.0
    }
}

pub const PAD_COUNT: usize = PadId::COUNT;

/// Which face button is Switch A. `TOTK_PAD_LAYOUT`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PadLayout {
    /// East A, south B, west Y, north X.
    Nintendo = 0,
    /// South A, east B, west X, north Y.
    Xbox = 1,
}

pub const PAD_LAYOUT_COUNT: usize = 2;

impl PadLayout {
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Label SDL reports for a face button. `None` for any other control or no gamepad.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PadFaceLabel {
    None = 0,
    A = 1,
    B = 2,
    X = 3,
    Y = 4,
    Cross = 5,
    Circle = 6,
    Square = 7,
    Triangle = 8,
}

/// Switch stick. Full deflection is ±[`Stick::MAX`]; up is positive `y`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Stick {
    pub x: i32,
    pub y: i32,
}

impl Stick {
    pub const MAX: i32 = 32767;
    pub const NEUTRAL: Self = Self { x: 0, y: 0 };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StickSide {
    Left,
    Right,
}

/// Bits of [`Action`]. Stick directions occupy bits 16..23 once a sample derives them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct NpadButtons(pub u64);

impl NpadButtons {
    pub const fn bit(action: Action) -> Self {
        Self(1 << action as u8)
    }

    pub const fn contains(self, action: Action) -> bool {
        self.0 & Self::bit(action).0 != 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

pub const BINDING_MAX: usize = 96;
pub const PAD_BINDING_MAX: usize = 48;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyBinding {
    pub key: KeyId,
    pub action: Action,
}

impl KeyBinding {
    pub const EMPTY: Self = Self {
        key: KeyId::NONE,
        action: Action::A,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PadBinding {
    pub pad: PadId,
    pub action: Action,
}

impl PadBinding {
    pub const EMPTY: Self = Self {
        pad: PadId::NONE,
        action: Action::A,
    };
}

/// Keyboard and mouse table, plus one gamepad table per [`PadLayout`].
/// Slots at or past the counts are unused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputMap {
    pub keys: [KeyBinding; BINDING_MAX],
    pub key_count: usize,
    pub pads: [[PadBinding; PAD_BINDING_MAX]; PAD_LAYOUT_COUNT],
    pub pad_counts: [usize; PAD_LAYOUT_COUNT],
}

impl InputMap {
    pub const fn empty() -> Self {
        Self {
            keys: [KeyBinding::EMPTY; BINDING_MAX],
            key_count: 0,
            pads: [[PadBinding::EMPTY; PAD_BINDING_MAX]; PAD_LAYOUT_COUNT],
            pad_counts: [0; PAD_LAYOUT_COUNT],
        }
    }
}

/// Caller-owned latch for a two-button chord.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ChordLatch {
    pub held: bool,
}

pub fn reset(_map: &mut InputMap) {
    super::pending("map")
}

pub fn action_name(_action: Action) -> Option<&'static str> {
    super::pending("map")
}

pub fn key_name(_key: KeyId) -> Option<&'static str> {
    super::pending("map")
}

pub fn pad_name(_pad: PadId) -> Option<&'static str> {
    super::pending("map")
}

/// Replaces bindings of the named action from a comma-separated `key:` / `pad:` list.
pub fn bind(_map: &mut InputMap, _button: &str, _list: &str) -> bool {
    super::pending("map")
}

/// Applies `TOTK_BIND_*` over the defaults. The config owner supplies the live values later.
pub fn configure(_map: &mut InputMap) {
    super::pending("map")
}

/// `"nintendo"` and `"xbox_prompts"` are Nintendo. `"xbox"` is Xbox.
/// Anything else follows `east_labelled_a`.
pub fn pad_layout_pick(_setting: Option<&str>, _east_labelled_a: bool) -> PadLayout {
    super::pending("map")
}

pub fn pad_buttons(_map: &InputMap, _down: &[bool; PAD_COUNT], _layout: PadLayout) -> NpadButtons {
    super::pending("map")
}

/// Button bits 0..15. Stick directions are not included.
pub fn key_buttons(_map: &InputMap, _down: &[bool; KEY_COUNT]) -> NpadButtons {
    super::pending("map")
}

pub fn stick_from_keys(_map: &InputMap, _down: &[bool; KEY_COUNT], _stick: StickSide) -> Stick {
    super::pending("map")
}

/// Raw mouse counts over `dt_s` seconds. Full deflection is 3000 / sens counts per second.
pub fn mouse_stick(_dx: i32, _dy: i32, _dt_s: f64, _sens: f32) -> Stick {
    super::pending("map")
}

/// Round dead zone as a fraction of full deflection, in `0..=0.5`.
pub fn pad_stick(_x: i32, _y: i32, _dead: f32) -> Stick {
    super::pending("map")
}

pub fn keys_of(_map: &InputMap, _action: Action, _out: &mut [KeyId]) -> usize {
    super::pending("map")
}

pub fn pads_of(_map: &InputMap, _action: Action, _layout: PadLayout, _out: &mut [PadId]) -> usize {
    super::pending("map")
}

/// Slot 0 or 1. Returns the action that lost `key`, if another row had it.
pub fn set_key(_map: &mut InputMap, _action: Action, _slot: u8, _key: KeyId) -> Option<Action> {
    super::pending("map")
}

/// Physical buttons are written into every layout. Returns the action that swapped.
pub fn set_pad(
    _map: &mut InputMap,
    _action: Action,
    _layout: PadLayout,
    _pad: PadId,
) -> Option<Action> {
    super::pending("map")
}

/// Bind-line text for `action`. Empty when the row is still the default.
pub fn bind_line(_map: &InputMap, _action: Action) -> String {
    super::pending("map")
}

/// Minus+Plus. True on the poll both go down. Clears those bits while latched.
/// An open menu forces a neutral pad.
pub fn menu_gate(
    _held: &mut ChordLatch,
    _menu_open: bool,
    _buttons: &mut NpadButtons,
    _sticks: &mut [Stick; 2],
) -> bool {
    super::pending("map")
}

/// L3+R3. Same latch as [`menu_gate`]. The game sees neither click while it holds.
pub fn overlay_gate(_held: &mut ChordLatch, _buttons: &mut NpadButtons) -> bool {
    super::pending("map")
}

const _: () = assert!(KeyId::GRAVE.raw() as usize + 1 == KEY_COUNT);
const _: () = assert!(PadId::RPADDLE2.raw() as usize + 1 == PAD_COUNT);
const _: () = assert!(Action::StickRDown as u8 as usize + 1 == Action::COUNT);
