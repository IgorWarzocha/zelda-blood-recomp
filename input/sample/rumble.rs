//! Motor curve, and whether the open pad accepted a rumble.

use crate::envset;
use crate::window::pad;
use crate::window::pad_read;

pub fn motor(amplitude: f32, curve: f32, strength: f32) -> u16 {
    if !(amplitude > 0.0) || !(strength > 0.0) {
        return 0;
    }
    let shaped = amplitude.min(1.0).powf(curve) * strength * 65535.0 + 0.5;
    if shaped >= 65535.0 {
        65535
    } else {
        shaped as u16
    }
}

pub fn play(low: u16, high: u16, duration_ms: u32) -> bool {
    let mut pad = pad::lock();
    pad_read::rumble(&mut pad, low, high, duration_ms)
}

pub fn play_hd(sides: [[f32; 4]; 2], duration_ms: u32) -> bool {
    let mut pad = pad::lock();
    pad_read::rumble_hd(&mut pad, sides, duration_ms)
}

pub fn triggers_enabled() -> bool {
    envset::boolean("RUMBLE_TRIGGERS")
}
