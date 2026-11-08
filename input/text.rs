//! Software-keyboard front end for the SDL window.
//!
//! The applet builds the request and owns UTF conversion. This module only answers
//! [`TextRequest`]. The SDL front end has no text field yet: it takes the initial
//! text, or cancels when `TOTK_SWKBD_TEST=cancel`. Opening it blocks the game pad
//! through [`super::sample::Sampler::block`].
#![allow(dead_code, unused_variables)]

/// UTF-16 units, not counting a terminator. The prompt field holds this many.
pub const PROMPT_LIMIT: usize = 0x100;

/// Longest applet text, in UTF-16 units, not counting a terminator.
pub const TEXT_LIMIT: usize = 500;

/// Disabled-key bits from the applet: bit 1 space, 2 `@`, 3 `%`, 4 `/`, 5 `\`, 6 digits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DisabledKeys(pub u32);

impl DisabledKeys {
    pub const SPACE: u32 = 1 << 1;
    pub const AT: u32 = 1 << 2;
    pub const PERCENT: u32 = 1 << 3;
    pub const SLASH: u32 = 1 << 4;
    pub const BACKSLASH: u32 = 1 << 5;
    pub const DIGITS: u32 = 1 << 6;
}

/// Front-end request. Strings are UTF-16 units without a terminator stored in the vec.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextRequest {
    pub prompt: Vec<u16>,
    pub initial: Vec<u16>,
    /// The starting text came from the game rather than the catalog default.
    pub initial_is_games: bool,
    pub max_len: usize,
    pub min_len: usize,
    pub password: bool,
    pub numeric: bool,
    pub disabled: DisabledKeys,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TextEntry {
    Accepted { units: Vec<u16> },
    Cancelled,
}

/// Shows the entry and waits. Runs on the guest thread that asked, with the game pad blocked.
pub fn run(_request: &TextRequest) -> TextEntry {
    super::pending("text")
}

/// Whether the applet would accept this UTF-16 unit.
pub fn character_allowed(unit: u16, disabled: DisabledKeys, digits_only: bool) -> bool {
    super::pending("text")
}
