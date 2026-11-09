//! Menu remapping. A stolen key or pad moves to the row being edited.

use super::action::Action;
use super::defaults::defaults;
use super::edit::{collected_keys, collected_pads, put_keys, put_pads, same_set};
use super::key::KeyId;
use super::model::InputMap;
use super::pad::{PadId, PadLayout};

/// Slot 0 or 1. Returns the action that lost `key`.
pub fn set_key(map: &mut InputMap, action: Action, slot: u8, key: KeyId) -> Option<Action> {
    let mut list = collected_keys(map, action);
    let lost = if key == KeyId::NONE {
        if (slot as usize) < list.len() {
            list.remove(slot as usize);
        }
        None
    } else {
        let previous = owner_of_key(map, action, key);
        if let Some(other) = previous {
            let kept: Vec<_> = collected_keys(map, other)
                .into_iter()
                .filter(|held| *held != key)
                .collect();
            put_keys(map, other, &kept);
        }
        list.retain(|held| *held != key);
        if (slot as usize) < list.len() {
            list[slot as usize] = key;
        } else {
            list.push(key);
        }
        previous
    };
    put_keys(map, action, &list);
    lost
}

/// Writes the physical button into every layout. Returns the action that swapped.
pub fn set_pad(
    map: &mut InputMap,
    action: Action,
    layout: PadLayout,
    pad: PadId,
) -> Option<Action> {
    let mine = collected_pads(map, action, layout);
    let other = owner_of_pad(map, action, layout, pad);
    if let Some(other_action) = other {
        let mut list: Vec<_> = collected_pads(map, other_action, layout)
            .into_iter()
            .filter(|held| *held != pad)
            .collect();
        if let Some(old) = mine.first().copied().filter(|old| *old != pad) {
            list.push(old);
        }
        put_pads(map, layout, other_action, &list);
    }
    let next = if pad == PadId::NONE {
        Vec::new()
    } else {
        vec![pad]
    };
    put_pads(map, layout, action, &next);
    if layout_is_default(map, layout) {
        let base = defaults();
        map.pads = base.pads;
        map.pad_counts = base.pad_counts;
        return other;
    }
    copy_across(map, layout, action, other);
    other
}

fn owner_of_key(map: &InputMap, action: Action, key: KeyId) -> Option<Action> {
    map.keys
        .iter()
        .take(map.key_count)
        .find(|binding| binding.key == key && binding.action != action)
        .map(|binding| binding.action)
}

fn owner_of_pad(map: &InputMap, action: Action, layout: PadLayout, pad: PadId) -> Option<Action> {
    if pad == PadId::NONE {
        return None;
    }
    let rows = &map.pads[layout.index()];
    rows.iter()
        .take(map.pad_counts[layout.index()])
        .find(|binding| binding.pad == pad && binding.action != action)
        .map(|binding| binding.action)
}

fn copy_across(map: &mut InputMap, layout: PadLayout, action: Action, other: Option<Action>) {
    let mut pinned = vec![Action::A, Action::B, Action::X, Action::Y, action];
    if let Some(other_action) = other {
        pinned.push(other_action);
    }
    for pinned_action in pinned {
        let list = collected_pads(map, pinned_action, layout);
        for other_layout in [PadLayout::Nintendo, PadLayout::Xbox] {
            if other_layout != layout {
                put_pads(map, other_layout, pinned_action, &list);
            }
        }
    }
}

fn layout_is_default(map: &InputMap, layout: PadLayout) -> bool {
    let base = defaults();
    (0..Action::StickLLeft as u8).all(|raw| {
        let action = Action::from_raw(raw).expect("button action");
        same_set(
            &collected_pads(map, action, layout),
            &collected_pads(&base, action, layout),
        )
    })
}
