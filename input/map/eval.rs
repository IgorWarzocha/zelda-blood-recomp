//! Held keys and pad positions to Switch buttons and stick samples.

use super::action::Action;
use super::bits::{NpadButtons, Stick, StickSide};
use super::key::KEY_COUNT;
use super::model::InputMap;
use super::pad::{PAD_COUNT, PadLayout};

const DIAGONAL: i32 = 23170;
const MOUSE_FULL_CPS: f64 = 3000.0;

pub fn pad_buttons(map: &InputMap, down: &[bool; PAD_COUNT], layout: PadLayout) -> NpadButtons {
    let mut bits = NpadButtons(0);
    let rows = &map.pads[layout.index()];
    for binding in rows.iter().take(map.pad_counts[layout.index()]) {
        if down.get(binding.pad.index()).copied().unwrap_or(false) {
            bits = bits.union(NpadButtons::bit(binding.action));
        }
    }
    bits
}

/// Button bits 0..15. Stick directions are not included.
pub fn key_buttons(map: &InputMap, down: &[bool; KEY_COUNT]) -> NpadButtons {
    let mut bits = NpadButtons(0);
    for binding in map.keys.iter().take(map.key_count) {
        if !binding.action.is_stick_direction() && down[binding.key.index()] {
            bits = bits.union(NpadButtons::bit(binding.action));
        }
    }
    bits
}

pub fn stick_from_keys(map: &InputMap, down: &[bool; KEY_COUNT], stick: StickSide) -> Stick {
    let first = match stick {
        StickSide::Left => Action::StickLLeft as u8,
        StickSide::Right => Action::StickRLeft as u8,
    };
    let mut dir = [false; 4];
    for binding in map.keys.iter().take(map.key_count) {
        let offset = binding.action as i16 - i16::from(first);
        if (0..4).contains(&offset) && down[binding.key.index()] {
            dir[offset as usize] = true;
        }
    }
    let dx = i32::from(dir[2]) - i32::from(dir[0]);
    let dy = i32::from(dir[1]) - i32::from(dir[3]);
    let reach = if dx != 0 && dy != 0 {
        DIAGONAL
    } else {
        Stick::MAX
    };
    Stick {
        x: dx * reach,
        y: dy * reach,
    }
}

/// Full deflection is `3000 / sens` counts per second. Up (`dy` negative) is +y.
pub fn mouse_stick(dx: i32, dy: i32, dt_s: f64, sens: f32) -> Stick {
    if !(dt_s > 0.0) || !(sens > 0.0) {
        return Stick::NEUTRAL;
    }
    let scale = f64::from(Stick::MAX) * f64::from(sens) / (MOUSE_FULL_CPS * dt_s);
    let mut x = f64::from(dx) * scale;
    let mut y = -f64::from(dy) * scale;
    let length = (x * x + y * y).sqrt();
    if length > f64::from(Stick::MAX) {
        let clamp = f64::from(Stick::MAX) / length;
        x *= clamp;
        y *= clamp;
    }
    Stick {
        x: round_i32(x),
        y: round_i32(y),
    }
}

/// Round dead zone as a fraction of full deflection. Inside the circle the stick is neutral.
pub fn pad_stick(x: i32, y: i32, dead: f32) -> Stick {
    let fx = f64::from(x) / f64::from(Stick::MAX);
    let fy = f64::from(y) / f64::from(Stick::MAX);
    let magnitude = (fx * fx + fy * fy).sqrt();
    let dead = f64::from(dead);
    if !(dead < 1.0) || magnitude <= dead {
        return Stick::NEUTRAL;
    }
    let scale = (magnitude.min(1.0) - dead) / (1.0 - dead) / magnitude;
    Stick {
        x: round_i32((fx * scale).clamp(-1.0, 1.0) * f64::from(Stick::MAX)),
        y: round_i32((fy * scale).clamp(-1.0, 1.0) * f64::from(Stick::MAX)),
    }
}

fn round_i32(value: f64) -> i32 {
    value.round_ties_even() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::defaults;

    #[test]
    fn deadzone_rests_at_zero_and_keeps_full_deflection() {
        assert_eq!(pad_stick(1000, -1000, 0.08), Stick::NEUTRAL);
        assert_eq!(
            pad_stick(Stick::MAX, 0, 0.0),
            Stick {
                x: Stick::MAX,
                y: 0
            }
        );
    }

    #[test]
    fn wasd_drives_the_left_stick() {
        let map = defaults();
        let mut down = [false; KEY_COUNT];
        down[crate::map::KeyId::W.index()] = true;
        assert_eq!(
            stick_from_keys(&map, &down, StickSide::Left),
            Stick {
                x: 0,
                y: Stick::MAX
            }
        );
    }

    #[test]
    fn mouse_up_is_positive_y() {
        let stick = mouse_stick(0, -3000, 1.0, 1.0);
        assert_eq!(stick.y, Stick::MAX);
        assert_eq!(stick.x, 0);
    }
}
