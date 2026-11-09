//! Gamepad controls by position, and which face button is Switch A.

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

/// Label SDL reports for a face button.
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

const NAMES: [&str; PAD_COUNT] = [
    "",
    "south",
    "east",
    "west",
    "north",
    "lstick",
    "rstick",
    "l",
    "r",
    "start",
    "back",
    "dpad_left",
    "dpad_up",
    "dpad_right",
    "dpad_down",
    "zl",
    "zr",
    "lpaddle1",
    "rpaddle1",
    "lpaddle2",
    "rpaddle2",
];

pub fn pad_name(pad: PadId) -> Option<&'static str> {
    let name = NAMES.get(pad.index()).copied()?;
    if name.is_empty() { None } else { Some(name) }
}

pub fn pad_from_name(name: &str) -> Option<PadId> {
    NAMES
        .iter()
        .position(|known| !known.is_empty() && known.eq_ignore_ascii_case(name))
        .and_then(|index| PadId::from_raw(u8::try_from(index).ok()?))
}

/// `"nintendo"` and `"xbox_prompts"` are Nintendo. `"xbox"` is Xbox.
/// Anything else follows `east_labelled_a`.
pub fn pad_layout_pick(setting: Option<&str>, east_labelled_a: bool) -> PadLayout {
    match setting.map(str::to_ascii_lowercase).as_deref() {
        Some("nintendo" | "xbox_prompts") => PadLayout::Nintendo,
        Some("xbox") => PadLayout::Xbox,
        _ if east_labelled_a => PadLayout::Nintendo,
        _ => PadLayout::Xbox,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_follows_the_east_button_label() {
        assert_eq!(pad_layout_pick(Some("auto"), true), PadLayout::Nintendo);
        assert_eq!(pad_layout_pick(None, false), PadLayout::Xbox);
        assert_eq!(
            pad_layout_pick(Some("xbox_prompts"), false),
            PadLayout::Nintendo
        );
    }
}
