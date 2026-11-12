//! Steam Input's virtual pad has no gyroscope. Steam hides the Valve
//! controller that does, via `SDL_GAMECONTROLLER_IGNORE_DEVICES`, for games
//! it launches. The Steam Deck stays hidden: SDL's Deck driver resets
//! trackpad and button settings when that device is opened beside Steam Input.

use sdl3_sys::hints::{
    SDL_HINT_GAMECONTROLLER_IGNORE_DEVICES, SDL_HINT_OVERRIDE, SDL_SetHintWithPriority,
};

const VALVE: u16 = 0x28de;
const DECK: u32 = 0x1205;
const CAP: usize = 4095;

pub(super) fn release_valve_ignore_list() {
    let Ok(list) = std::env::var("SDL_GAMECONTROLLER_IGNORE_DEVICES") else {
        return;
    };
    let Some(kept) = without_valve(&list) else {
        return;
    };
    let Ok(value) = std::ffi::CString::new(kept) else {
        return;
    };
    // Safety: the hint name is SDL's static string. SDL copies `value` before
    // returning. Override replaces the environment variable of the same name.
    let ok = unsafe {
        SDL_SetHintWithPriority(
            SDL_HINT_GAMECONTROLLER_IGNORE_DEVICES,
            value.as_ptr(),
            SDL_HINT_OVERRIDE,
        )
    };
    if ok {
        eprintln!(
            "input: Valve controllers other than the Steam Deck were taken out of Steam's ignore list, for their gyroscopes"
        );
    }
}

/// A real Valve pad beside an open Steam Input pad: its buttons and sticks
/// already arrive through that pad, so only its motion is read.
pub(super) fn motion_only(vendor: u16, steam: u64, stand_in_open: bool) -> bool {
    stand_in_open && vendor == VALVE && steam == 0
}

fn without_valve(list: &str) -> Option<String> {
    let list = list.trim_start_matches([' ', '\t']);
    if list.is_empty() || list.starts_with('@') {
        return None;
    }
    let mut kept = String::new();
    let mut dropped = 0usize;
    for entry in list.split(',') {
        if entry.is_empty() {
            continue;
        }
        if valve_not_deck(entry) {
            dropped += 1;
            continue;
        }
        let extra = if kept.is_empty() { 0 } else { 1 };
        if kept.len() + extra + entry.len() > CAP {
            return None;
        }
        if extra == 1 {
            kept.push(',');
        }
        kept.push_str(entry);
    }
    (dropped > 0).then_some(kept)
}

fn valve_not_deck(entry: &str) -> bool {
    let entry = entry.trim_start_matches([' ', '\t']);
    let Some((vendor, rest)) = split_hex(entry) else {
        return false;
    };
    if vendor != u32::from(VALVE) {
        return false;
    }
    let product = rest
        .strip_prefix('/')
        .and_then(|rest| split_hex(rest).map(|(value, _)| value))
        .unwrap_or(0);
    product != DECK
}

fn split_hex(input: &str) -> Option<(u32, &str)> {
    let rest = input
        .strip_prefix("0x")
        .or_else(|| input.strip_prefix("0X"))
        .unwrap_or(input);
    let end = rest
        .find(|c: char| !c.is_ascii_hexdigit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let value = u32::from_str_radix(&rest[..end], 16).ok()?;
    let consumed = input.len() - rest.len() + end;
    Some((value, &input[consumed..]))
}
