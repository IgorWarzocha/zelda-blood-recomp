//! Binding row storage and edits. Slots at or past the counts are unused.

use super::action::Action;
use super::key::KeyId;
use super::pad::{PAD_LAYOUT_COUNT, PadId, PadLayout};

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


pub fn keys_of(map: &InputMap, action: Action, out: &mut [KeyId]) -> usize {
    let mut count = 0;
    for binding in map.keys.iter().take(map.key_count) {
        if binding.action == action && count < out.len() {
            out[count] = binding.key;
            count += 1;
        }
    }
    count
}

pub fn pads_of(map: &InputMap, action: Action, layout: PadLayout, out: &mut [PadId]) -> usize {
    let mut count = 0;
    let rows = &map.pads[layout.index()];
    for binding in rows.iter().take(map.pad_counts[layout.index()]) {
        if binding.action == action && count < out.len() {
            out[count] = binding.pad;
            count += 1;
        }
    }
    count
}

pub fn collected_keys(map: &InputMap, action: Action) -> Vec<KeyId> {
    let mut out = vec![KeyId::NONE; BINDING_MAX];
    let count = keys_of(map, action, &mut out);
    out.truncate(count);
    out
}

pub fn collected_pads(map: &InputMap, action: Action, layout: PadLayout) -> Vec<PadId> {
    let mut out = vec![PadId::NONE; PAD_BINDING_MAX];
    let count = pads_of(map, action, layout, &mut out);
    out.truncate(count);
    out
}

pub fn put_keys(map: &mut InputMap, action: Action, list: &[KeyId]) {
    let mut kept = [KeyBinding::EMPTY; BINDING_MAX];
    let mut count = 0;
    for binding in map.keys.iter().take(map.key_count) {
        if binding.action != action {
            kept[count] = *binding;
            count += 1;
        }
    }
    for key in list.iter().take(BINDING_MAX.saturating_sub(count)) {
        kept[count] = KeyBinding { key: *key, action };
        count += 1;
    }
    map.keys = kept;
    map.key_count = count;
}

pub fn put_pads(map: &mut InputMap, layout: PadLayout, action: Action, list: &[PadId]) {
    let slot = layout.index();
    let mut kept = [PadBinding::EMPTY; PAD_BINDING_MAX];
    let mut count = 0;
    for binding in map.pads[slot].iter().take(map.pad_counts[slot]) {
        if binding.action != action {
            kept[count] = *binding;
            count += 1;
        }
    }
    for pad in list.iter().take(PAD_BINDING_MAX.saturating_sub(count)) {
        kept[count] = PadBinding { pad: *pad, action };
        count += 1;
    }
    map.pads[slot] = kept;
    map.pad_counts[slot] = count;
}

pub fn same_set<T: Copy + Eq>(left: &[T], right: &[T]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter().all(|item| {
        left.iter().filter(|candidate| *candidate == item).count()
            == right.iter().filter(|candidate| *candidate == item).count()
    })
}
