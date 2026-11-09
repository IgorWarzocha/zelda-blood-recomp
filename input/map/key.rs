//! Platform-neutral key and mouse-button ids. Dense values `0..KEY_COUNT`.
//! F1, F8, F10, F11, and Esc are not ids.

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

const NAMES: [&str; KEY_COUNT] = [
    "",
    "a",
    "b",
    "c",
    "d",
    "e",
    "f",
    "g",
    "h",
    "i",
    "j",
    "k",
    "l",
    "m",
    "n",
    "o",
    "p",
    "q",
    "r",
    "s",
    "t",
    "u",
    "v",
    "w",
    "x",
    "y",
    "z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "space",
    "tab",
    "lshift",
    "lctrl",
    "up",
    "down",
    "left",
    "right",
    "mouse_l",
    "mouse_r",
    "mouse_m",
    "mouse_x1",
    "mouse_x2",
    "enter",
    "backspace",
    "rshift",
    "rctrl",
    "lalt",
    "capslock",
    "insert",
    "delete",
    "home",
    "end",
    "pageup",
    "pagedown",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f9",
    "f12",
    "num0",
    "num1",
    "num2",
    "num3",
    "num4",
    "num5",
    "num6",
    "num7",
    "num8",
    "num9",
    "num_add",
    "num_sub",
    "num_mul",
    "num_div",
    "num_decimal",
    "minus",
    "equals",
    "lbracket",
    "rbracket",
    "semicolon",
    "apostrophe",
    "comma",
    "period",
    "slash",
    "backslash",
    "grave",
];

pub fn key_name(key: KeyId) -> Option<&'static str> {
    let name = NAMES.get(key.index()).copied()?;
    if name.is_empty() { None } else { Some(name) }
}

pub fn key_from_name(name: &str) -> Option<KeyId> {
    NAMES
        .iter()
        .position(|known| !known.is_empty() && known.eq_ignore_ascii_case(name))
        .and_then(|index| KeyId::from_raw(u8::try_from(index).ok()?))
}
