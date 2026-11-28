//! Default bindings and the text format for `TOTK_BIND_*` overrides.

use super::action::{Action, action_from_name, action_name};
use super::key::{KeyId, key_from_name, key_name};
use super::model::{InputMap, KeyBinding, PadBinding, collected_keys, collected_pads, put_keys, put_pads, same_set};
use super::pad::{PadId, PadLayout, pad_from_name, pad_name};

/// Replaces bindings of the named action. `true` when the line was applied.
pub fn bind(map: &mut InputMap, button: &str, list: &str) -> bool {
    let Some(action) = action_from_name(button) else {
        eprintln!("input: bind: unknown button '{button}'");
        return false;
    };
    let parsed = parse_list(action, button, list);
    if parsed.keys.is_empty()
        && parsed.pads.is_empty()
        && !parsed.none
        && !parsed.key_default
        && !parsed.pad_default
    {
        if parsed.bad {
            eprintln!("input: bind {button}: no valid entry, keeping the defaults");
        }
        return false;
    }
    let base = defaults();
    let mut keys = if parsed.key_default {
        collected_keys(&base, action)
    } else {
        Vec::new()
    };
    keys.extend(parsed.keys);
    put_keys(map, action, &keys);
    for layout in [PadLayout::Nintendo, PadLayout::Xbox] {
        let mut pads = if parsed.pad_default {
            collected_pads(&base, action, layout)
        } else {
            Vec::new()
        };
        pads.extend(parsed.pads.iter().copied());
        put_pads(map, layout, action, &pads);
    }
    true
}

/// Applies `TOTK_BIND_*` over the defaults.
pub fn configure(map: &mut InputMap) {
    *map = defaults();
    for raw in 0..Action::COUNT as u8 {
        let Some(action) = Action::from_raw(raw) else {
            continue;
        };
        let Some(name) = action_name(action) else {
            continue;
        };
        let Some(value) = crate::envset::get(&format!("BIND_{name}")) else {
            continue;
        };
        if bind(map, name, &value) {
            eprintln!("input: BIND_{name} = {value}");
        }
    }
}

struct Parsed {
    keys: Vec<KeyId>,
    pads: Vec<PadId>,
    none: bool,
    key_default: bool,
    pad_default: bool,
    bad: bool,
}

fn parse_list(action: Action, button: &str, list: &str) -> Parsed {
    let mut parsed = Parsed {
        keys: Vec::new(),
        pads: Vec::new(),
        none: false,
        key_default: false,
        pad_default: false,
        bad: false,
    };
    for raw in list.split(',') {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        if token.eq_ignore_ascii_case("none") {
            parsed.none = true;
            continue;
        }
        if !take_token(&mut parsed, action, token) {
            parsed.bad = true;
            eprintln!(
                "input: bind {button}: ignoring '{token}' (expected pad:<name> or key:<name>; stick directions take keys only)"
            );
        }
    }
    parsed
}

fn take_token(parsed: &mut Parsed, action: Action, token: &str) -> bool {
    if let Some(name) = prefix(token, "pad:") {
        if action.is_stick_direction() {
            return false;
        }
        if name.eq_ignore_ascii_case("default") {
            parsed.pad_default = true;
            return true;
        }
        return pad_from_name(name).is_some_and(|pad| {
            parsed.pads.push(pad);
            true
        });
    }
    let Some(name) = prefix(token, "key:") else {
        return false;
    };
    if name.eq_ignore_ascii_case("default") {
        parsed.key_default = true;
        return true;
    }
    key_from_name(name).is_some_and(|key| {
        parsed.keys.push(key);
        true
    })
}

fn prefix<'a>(token: &'a str, head: &str) -> Option<&'a str> {
    token
        .get(..head.len())
        .filter(|found| found.eq_ignore_ascii_case(head))
        .map(|_| &token[head.len()..])
        .map(str::trim)
}

/// The default keyboard bindings and both gamepad layouts.
pub fn defaults() -> InputMap {
    let mut map = InputMap::empty();
    let keys = [
        (KeyId::W, Action::StickLUp),
        (KeyId::A, Action::StickLLeft),
        (KeyId::S, Action::StickLDown),
        (KeyId::D, Action::StickLRight),
        (KeyId::UP, Action::StickRUp),
        (KeyId::LEFT, Action::StickRLeft),
        (KeyId::DOWN, Action::StickRDown),
        (KeyId::RIGHT, Action::StickRRight),
        (KeyId::MOUSE_L, Action::Y),
        (KeyId::MOUSE_R, Action::Zl),
        (KeyId::Z, Action::Zl),
        (KeyId::F, Action::Zr),
        (KeyId::X, Action::Zr),
        (KeyId::SPACE, Action::X),
        (KeyId::LSHIFT, Action::B),
        (KeyId::E, Action::A),
        (KeyId::Q, Action::L),
        (KeyId::R, Action::R),
        (KeyId::LCTRL, Action::StickL),
        (KeyId::C, Action::StickR),
        (KeyId::N1, Action::Left),
        (KeyId::N2, Action::Up),
        (KeyId::N3, Action::Right),
        (KeyId::N4, Action::Down),
        (KeyId::TAB, Action::Plus),
        (KeyId::M, Action::Minus),
    ];
    for (key, action) in keys {
        map.keys[map.key_count] = KeyBinding { key, action };
        map.key_count += 1;
    }
    write_layout(
        &mut map,
        PadLayout::Nintendo,
        Action::B,
        Action::A,
        Action::Y,
        Action::X,
    );
    write_layout(
        &mut map,
        PadLayout::Xbox,
        Action::A,
        Action::B,
        Action::X,
        Action::Y,
    );
    map
}

fn write_layout(
    map: &mut InputMap,
    layout: PadLayout,
    south: Action,
    east: Action,
    west: Action,
    north: Action,
) {
    let pads = [
        (PadId::SOUTH, south),
        (PadId::EAST, east),
        (PadId::WEST, west),
        (PadId::NORTH, north),
        (PadId::LSTICK, Action::StickL),
        (PadId::RSTICK, Action::StickR),
        (PadId::L, Action::L),
        (PadId::R, Action::R),
        (PadId::START, Action::Plus),
        (PadId::BACK, Action::Minus),
        (PadId::DPAD_LEFT, Action::Left),
        (PadId::DPAD_UP, Action::Up),
        (PadId::DPAD_RIGHT, Action::Right),
        (PadId::DPAD_DOWN, Action::Down),
        (PadId::ZL, Action::Zl),
        (PadId::ZR, Action::Zr),
    ];
    let slot = layout.index();
    for (index, (pad, action)) in pads.into_iter().enumerate() {
        map.pads[slot][index] = PadBinding { pad, action };
    }
    map.pad_counts[slot] = pads.len();
}

pub fn reset(map: &mut InputMap) {
    *map = defaults();
}

/// Bind-line text. Empty when the row is still the default.
pub fn bind_line(map: &InputMap, action: Action) -> String {
    let base = defaults();
    let keys = collected_keys(map, action);
    let key_default = same_set(&keys, &collected_keys(&base, action));
    let pad_default = [PadLayout::Nintendo, PadLayout::Xbox]
        .into_iter()
        .all(|layout| {
            same_set(
                &collected_pads(map, action, layout),
                &collected_pads(&base, action, layout),
            )
        });
    if key_default && pad_default {
        return String::new();
    }
    let mut parts = Vec::new();
    if key_default {
        parts.push("key:default".to_string());
    } else {
        for key in keys {
            parts.push(format!("key:{}", key_name(key).unwrap_or("")));
        }
    }
    if pad_default && !action.is_stick_direction() {
        parts.push("pad:default".to_string());
    } else if !pad_default {
        for pad in collected_pads(map, action, PadLayout::Nintendo) {
            parts.push(format!("pad:{}", pad_name(pad).unwrap_or("")));
        }
    }
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join(", ")
    }
}
