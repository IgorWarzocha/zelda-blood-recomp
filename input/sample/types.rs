//! What a poll returns to the game, the menu, and a remapping row.

use crate::map::{KeyId, NpadButtons, PadId, Stick};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NpadSample {
    pub buttons: NpadButtons,
    pub left: Stick,
    pub right: Stick,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PadRead {
    pub buttons: NpadButtons,
    pub left: Stick,
}

/// `Live` passes input through. `Blocked` is text entry or the menu.
/// `AwaitRelease` ends on the first poll with nothing held.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SampleGate {
    Live,
    Blocked,
    AwaitRelease,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capture {
    None,
    Key(KeyId),
    Pad(PadId),
    Cancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rumble {
    pub low: u16,
    pub high: u16,
    pub duration_ms: u32,
}

