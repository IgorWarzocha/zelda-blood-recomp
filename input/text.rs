//! Software-keyboard front end for the SDL window.
//!
//! There is no text field yet. The front end takes the initial text, or
//! cancels when `TOTK_SWKBD_TEST=cancel`. An empty initial text is a cancel,
//! matching the SDL host returning no units.

use crate::envset;

pub const PROMPT_LIMIT: usize = 0x100;
pub const TEXT_LIMIT: usize = 500;

/// Disabled-key bits: bit 1 space, 2 `@`, 3 `%`, 4 `/`, 5 `\`, 6 digits.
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextRequest {
    pub prompt: Vec<u16>,
    pub initial: Vec<u16>,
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

pub fn run(request: &TextRequest) -> TextEntry {
    answer(request, envset::get("SWKBD_TEST").as_deref())
}

pub fn answer(request: &TextRequest, test: Option<&str>) -> TextEntry {
    if test == Some("cancel") || request.initial.is_empty() {
        return TextEntry::Cancelled;
    }
    eprintln!(
        "swkbd: no text entry window on this host yet: the {} name is taken",
        if request.initial_is_games {
            "game's"
        } else {
            "default"
        }
    );
    TextEntry::Accepted {
        units: request.initial.clone(),
    }
}

pub fn character_allowed(unit: u16, disabled: DisabledKeys, digits_only: bool) -> bool {
    let digit = (b'0' as u16..=b'9' as u16).contains(&unit);
    if digits_only && !digit {
        return false;
    }
    if unit < 0x20 || unit == 0x7f {
        return false;
    }
    if disabled.0 & DisabledKeys::SPACE != 0 && unit == b' ' as u16 {
        return false;
    }
    if disabled.0 & DisabledKeys::AT != 0 && unit == b'@' as u16 {
        return false;
    }
    if disabled.0 & DisabledKeys::PERCENT != 0 && unit == b'%' as u16 {
        return false;
    }
    if disabled.0 & DisabledKeys::SLASH != 0 && unit == b'/' as u16 {
        return false;
    }
    if disabled.0 & DisabledKeys::BACKSLASH != 0 && unit == b'\\' as u16 {
        return false;
    }
    if disabled.0 & DisabledKeys::DIGITS != 0 && digit {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horse_name_rejects_disabled_marks_and_an_empty_answer() {
        let disabled =
            DisabledKeys(DisabledKeys::AT | DisabledKeys::PERCENT | DisabledKeys::BACKSLASH);
        assert!(!character_allowed(b'@' as u16, disabled, false));
        assert!(character_allowed(b'E' as u16, disabled, false));
        assert_eq!(answer(&request(vec![]), None), TextEntry::Cancelled);
        assert!(matches!(
            answer(&request(vec![b'E' as u16]), Some("cancel")),
            TextEntry::Cancelled
        ));
    }

    fn request(initial: Vec<u16>) -> TextRequest {
        TextRequest {
            prompt: Vec::new(),
            initial,
            initial_is_games: true,
            max_len: 9,
            min_len: 0,
            password: false,
            numeric: false,
            disabled: DisabledKeys::default(),
        }
    }
}
