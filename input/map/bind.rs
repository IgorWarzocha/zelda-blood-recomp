//! `TOTK_BIND_*` lines: comma-separated `key:` and `pad:` entries.

use super::action::{Action, action_from_name, action_name};
use super::defaults::defaults;
use super::edit::{collected_keys, collected_pads, put_keys, put_pads};
use super::key::{KeyId, key_from_name};
use super::model::InputMap;
use super::pad::{PadId, PadLayout, pad_from_name};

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

#[cfg(test)]
mod tests {
    use super::{bind, collected_keys, defaults};
    use crate::map::{Action, KeyId};

    #[test]
    fn a_key_line_replaces_the_default_key() {
        let mut map = defaults();
        assert!(bind(&mut map, "A", "key:space"));
        assert_eq!(collected_keys(&map, Action::A), vec![KeyId::SPACE]);
    }
}
