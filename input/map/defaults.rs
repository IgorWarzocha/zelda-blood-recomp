//! Default keyboard and the two gamepad layouts.

use super::action::Action;
use super::key::KeyId;
use super::model::{InputMap, KeyBinding, PadBinding};
use super::pad::{PadId, PadLayout};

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
