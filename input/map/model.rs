//! Binding rows. Slots at or past the counts are unused.

use super::action::Action;
use super::key::KeyId;
use super::pad::{PAD_LAYOUT_COUNT, PadId};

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

/// Keyboard and mouse table, plus one gamepad table per [`super::pad::PadLayout`].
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
