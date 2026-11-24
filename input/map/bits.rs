//! Switch stick samples and npad bit sets.

use super::action::Action;

/// Full deflection is ±[`Stick::MAX`]; up is positive `y`.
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

/// Bits of [`Action`]. The host menu derives stick directions into bits 16..23.
/// The guest npad word leaves those bits clear.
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

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}
