//! Bind-line text. Empty when the row is still the default.

use super::action::{Action, action_name};
use super::defaults::defaults;
use super::edit::{collected_keys, collected_pads, same_set};
use super::key::key_name;
use super::model::InputMap;
use super::pad::{PadLayout, pad_name};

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

pub fn named(action: Action) -> &'static str {
    action_name(action).unwrap_or("")
}
