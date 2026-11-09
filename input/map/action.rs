//! HidNpadButton bit numbers. Values 16..23 are stick directions.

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

const NAMES: [&str; Action::COUNT] = [
    "A",
    "B",
    "X",
    "Y",
    "LCLICK",
    "RCLICK",
    "L",
    "R",
    "ZL",
    "ZR",
    "PLUS",
    "MINUS",
    "LEFT",
    "UP",
    "RIGHT",
    "DOWN",
    "LSTICK_LEFT",
    "LSTICK_UP",
    "LSTICK_RIGHT",
    "LSTICK_DOWN",
    "RSTICK_LEFT",
    "RSTICK_UP",
    "RSTICK_RIGHT",
    "RSTICK_DOWN",
];

pub fn action_name(action: Action) -> Option<&'static str> {
    NAMES.get(action as usize).copied()
}

pub fn action_from_name(name: &str) -> Option<Action> {
    NAMES
        .iter()
        .position(|known| known.eq_ignore_ascii_case(name))
        .and_then(|index| Action::from_raw(u8::try_from(index).ok()?))
}
