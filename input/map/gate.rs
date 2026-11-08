//! Minus+Plus opens the menu. L3+R3 steps the performance overlay.

use super::action::Action;
use super::bits::{NpadButtons, Stick};
use super::model::ChordLatch;

/// True on the poll both go down. Clears those bits while the chord is latched.
///
/// The game poll drops the whole sample while the menu is open. This leaves the
/// pad intact so the menu can read it.
pub fn menu_gate(
    held: &mut ChordLatch,
    menu_open: bool,
    buttons: &mut NpadButtons,
    sticks: &mut [Stick; 2],
) -> bool {
    let _ = (menu_open, sticks);
    chord(
        held,
        buttons,
        NpadButtons::bit(Action::Minus).union(NpadButtons::bit(Action::Plus)),
    )
}

/// The game sees neither click while the chord is held.
pub fn overlay_gate(held: &mut ChordLatch, buttons: &mut NpadButtons) -> bool {
    chord(
        held,
        buttons,
        NpadButtons::bit(Action::StickL).union(NpadButtons::bit(Action::StickR)),
    )
}

fn chord(held: &mut ChordLatch, buttons: &mut NpadButtons, combo: NpadButtons) -> bool {
    let raw = buttons.0 & combo.0;
    let edge = if held.held {
        held.held = raw != 0;
        false
    } else if raw == combo.0 {
        held.held = true;
        true
    } else {
        false
    };
    if held.held {
        *buttons = buttons.difference(combo);
    }
    edge
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_chord_toggles_once_and_hides_both_buttons() {
        let mut held = ChordLatch::default();
        let mut buttons = NpadButtons::bit(Action::Minus).union(NpadButtons::bit(Action::Plus));
        let mut sticks = [Stick::NEUTRAL; 2];
        assert!(menu_gate(&mut held, false, &mut buttons, &mut sticks));
        assert!(buttons.is_empty());
        buttons = NpadButtons::bit(Action::Minus);
        assert!(!menu_gate(&mut held, false, &mut buttons, &mut sticks));
        assert!(!buttons.contains(Action::Minus));
    }
}
